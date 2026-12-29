//! Connects `oriel-bridge::AgentDesk` + `AgentService` to `oriel-holder::HolderEngine`.
//!
//! Secrets live only inside ephemeral `PlaceholderRegistry` entries scoped to
//! `(machine_id, run_id)` and are authorized per-request via `AgentService::authorize`,
//! racing every outbound HTTPS call against `Lease::ended()` so "Stop agents" or
//! approval revocation aborts in-flight traffic immediately.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use oriel_agent_proto::{
    AGENT_PROTO_VERSION, BrowserTarget, GrantInfo, LoginName, MAX_DATA_CHUNK_BYTES, Refusal,
    RequestHead, RunId, ToAgent, ToHolder, decode_to_holder, encode_to_agent,
};
use oriel_bridge::{AgentDesk, AgentId, AgentLink, Bridge, NotUnderstood, Serving};
use oriel_domain::agent::{AccessLevel, SecretHandle, SecretPlace, classify_http_request};
use oriel_domain::services::{KnownService, find_service_by_host, find_service_by_id};
use oriel_holder::{BoundSecret, HolderEngine, HolderError, PlaceholderRegistry};
use oriel_ipc_proto::{AgentFillErrorCode, AgentFillOutcome, FieldKind};

use super::{Access, AgentCall, AgentService, CallResult, Granted, Refused, Want};
use crate::now_ms;

/// Maximum buffered request body size from an agent stream (32 MiB).
const MAX_REQUEST_BODY_BYTES: usize = 32 * 1024 * 1024;

/// Default placeholder lifetime when an approval has no explicit expiry ("Always") — 24h cap.
const DEFAULT_PLACEHOLDER_TTL_SECS: u64 = 24 * 60 * 60;

/// Build the desktop [`AgentDesk`] backed by [`HolderEngine`] and `agents`.
#[must_use]
pub fn holder_desk(agents: AgentService) -> Arc<dyn AgentDesk> {
    Arc::new(DesktopHolderDesk {
        agents,
        engine: HolderEngine::new(),
        bridge: Arc::new(OnceLock::new()),
    })
}

/// Test/custom constructor allowing a custom [`HolderEngine`] (e.g. custom root CA + DNS pin).
#[must_use]
pub fn holder_desk_with_engine(agents: AgentService, engine: HolderEngine) -> Arc<dyn AgentDesk> {
    Arc::new(DesktopHolderDesk {
        agents,
        engine,
        bridge: Arc::new(OnceLock::new()),
    })
}

struct DesktopHolderDesk {
    agents: AgentService,
    engine: HolderEngine,
    bridge: Arc<OnceLock<Bridge>>,
}

impl AgentDesk for DesktopHolderDesk {
    fn greeting(&self) -> Vec<u8> {
        encode_to_agent(&ToAgent::Hello {
            version: AGENT_PROTO_VERSION,
        })
        .unwrap_or_default()
    }

    fn is_greeting(&self, message: &[u8]) -> bool {
        matches!(
            decode_to_holder(message),
            Ok(ToHolder::Hello { version }) if version == AGENT_PROTO_VERSION
        )
    }

    fn farewell(&self) -> Vec<u8> {
        encode_to_agent(&ToAgent::Stopped).unwrap_or_default()
    }

    fn attach_bridge(&self, bridge: Bridge) {
        let _ = self.bridge.set(bridge);
    }

    fn serve(&self, link: AgentLink) -> Serving {
        let agents = self.agents.clone();
        let engine = self.engine.clone();
        let bridge = Arc::clone(&self.bridge);
        Box::pin(serve_agent_link(agents, engine, bridge, link))
    }
}

struct PendingStream {
    run: RunId,
    head: RequestHead,
    body: Vec<u8>,
}

async fn serve_agent_link(
    agents: AgentService,
    engine: HolderEngine,
    bridge: Arc<OnceLock<Bridge>>,
    mut link: AgentLink,
) -> Result<(), NotUnderstood> {
    let mut registry = PlaceholderRegistry::new();
    let mut streams: HashMap<u32, PendingStream> = HashMap::new();

    while let Some(raw) = link.incoming.recv().await {
        let msg = decode_to_holder(&raw).map_err(|_| NotUnderstood)?;
        match msg {
            ToHolder::Hello { version } => {
                if version != AGENT_PROTO_VERSION {
                    return Err(NotUnderstood);
                }
                send_msg(
                    &link.outgoing,
                    &ToAgent::Hello {
                        version: AGENT_PROTO_VERSION,
                    },
                )
                .await;
            }
            ToHolder::Find { id, query } => match agents.find(&query) {
                Ok(found) => {
                    let logins = found
                        .into_iter()
                        .filter_map(|it| {
                            let handle = SecretHandle::parse(&it.handle).ok()?;
                            let svc = resolve_service(it.facts.service.as_deref(), &it.facts.hosts);
                            Some(LoginName {
                                handle,
                                name: it.facts.name,
                                hosts: it.facts.hosts,
                                service_id: svc.map(|s| s.id.to_owned()).or(it.facts.service),
                                username: None,
                            })
                        })
                        .collect();
                    send_msg(&link.outgoing, &ToAgent::Found { id, logins }).await;
                }
                Err(why) => {
                    send_msg(
                        &link.outgoing,
                        &ToAgent::Reset {
                            stream: id_to_stream(id),
                            why: map_refused(why, None),
                        },
                    )
                    .await;
                }
            },
            ToHolder::Begin { id, run, .. } => {
                let all = agents.all_granted(&link.agent, Some(run));
                let granted = issue_grants(&agents, &mut registry, &link.agent, run, all);
                send_msg(&link.outgoing, &ToAgent::Answered { id, granted }).await;
            }
            ToHolder::Ask {
                id,
                run,
                wants,
                reason,
            } => {
                let mapped: Vec<Want> = wants
                    .into_iter()
                    .map(|w| Want {
                        handle: w.handle.as_str().to_owned(),
                        access: map_access_in(w.access),
                    })
                    .collect();
                match agents.ask(&link.agent, run, &mapped, &reason).await {
                    Ok(approved) => {
                        let effective_run = run.unwrap_or([0u8; 16]);
                        let granted = issue_grants(
                            &agents,
                            &mut registry,
                            &link.agent,
                            effective_run,
                            approved,
                        );
                        send_msg(&link.outgoing, &ToAgent::Answered { id, granted }).await;
                    }
                    Err(why) => {
                        send_msg(
                            &link.outgoing,
                            &ToAgent::Reset {
                                stream: id_to_stream(id),
                                why: map_refused(why, None),
                            },
                        )
                        .await;
                    }
                }
            }
            ToHolder::End { run, .. } => {
                registry.end_run(&link.agent.id, run);
                agents.end_run(&link.agent.id, run);
            }
            ToHolder::Request { stream, run, head } => {
                if head.has_body {
                    streams.insert(
                        stream,
                        PendingStream {
                            run,
                            head,
                            body: Vec::new(),
                        },
                    );
                } else {
                    handle_http_request(
                        &agents,
                        &engine,
                        &registry,
                        &link.agent,
                        &link.outgoing,
                        stream,
                        run,
                        &head,
                        &[],
                    )
                    .await;
                }
            }
            ToHolder::Data {
                stream,
                bytes,
                last,
            } => {
                let mut oversized = false;
                if let Some(pending) = streams.get_mut(&stream) {
                    if pending.body.len().saturating_add(bytes.len()) > MAX_REQUEST_BODY_BYTES {
                        oversized = true;
                    } else {
                        pending.body.extend_from_slice(&bytes);
                    }
                }
                if oversized {
                    streams.remove(&stream);
                    send_msg(
                        &link.outgoing,
                        &ToAgent::Reset {
                            stream,
                            why: Refusal::ProtocolViolation {
                                detail: "request body exceeds limit".to_owned(),
                            },
                        },
                    )
                    .await;
                } else if last && let Some(pending) = streams.remove(&stream) {
                    handle_http_request(
                        &agents,
                        &engine,
                        &registry,
                        &link.agent,
                        &link.outgoing,
                        stream,
                        pending.run,
                        &pending.head,
                        &pending.body,
                    )
                    .await;
                }
            }
            ToHolder::Reset { stream } => {
                streams.remove(&stream);
            }
            ToHolder::Credit { .. } => {}
            ToHolder::BrowserFill {
                id,
                run,
                key,
                target,
            } => {
                handle_browser_fill(
                    &agents,
                    bridge.get(),
                    &link.agent,
                    &link.outgoing,
                    id,
                    run,
                    &key,
                    &target,
                )
                .await;
            }
            ToHolder::Sign { id, .. } | ToHolder::Mint { id, .. } => {
                send_msg(
                    &link.outgoing,
                    &ToAgent::Reset {
                        stream: id_to_stream(id),
                        why: Refusal::Internal {
                            detail: "operation not yet enabled on this holder".to_owned(),
                        },
                    },
                )
                .await;
            }
        }
    }

    registry.stop_all();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn handle_http_request(
    agents: &AgentService,
    engine: &HolderEngine,
    registry: &PlaceholderRegistry,
    agent: &AgentId,
    outgoing: &tokio::sync::mpsc::Sender<Vec<u8>>,
    stream: u32,
    run: RunId,
    head: &RequestHead,
    body: &[u8],
) {
    let now_unix = now_unix_secs();

    // Locate the placeholder in the run registry so we know which login handle is targeted,
    // then re-authorize that exact `(machine, run, handle, host, port, access)` via `AgentService`.
    let active = registry.active_for_run(&agent.id, run, now_unix);
    let matched = active.into_iter().find(|entry| {
        head.headers.iter().any(|(name, val)| {
            header_matches_placeholder(name, val, &entry.placeholder, &entry.bound.place)
        })
    });

    let Some(entry) = matched else {
        let call = AgentCall {
            machine_id: &agent.id,
            handle: None,
            method: &head.method,
            host: &head.host,
            path: &head.path,
            result: CallResult::Blocked,
            removed: 0,
        };
        agents.record(agent, &call);
        send_msg(
            outgoing,
            &ToAgent::Reset {
                stream,
                why: Refusal::InvalidPlaceholder,
            },
        )
        .await;
        return;
    };

    let content_type = head
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.as_str());
    let required = classify_http_request(
        &head.method,
        &head.path,
        content_type,
        if body.is_empty() { None } else { Some(body) },
        entry.bound.graphql_path.as_deref(),
    );

    let mut lease = match agents.authorize(
        &agent.id,
        run,
        entry.bound.handle.as_str(),
        &head.host,
        head.port,
        map_access_in(required),
    ) {
        Ok(lease) => lease,
        Err(why) => {
            let call = AgentCall {
                machine_id: &agent.id,
                handle: Some(entry.bound.handle.as_str()),
                method: &head.method,
                host: &head.host,
                path: &head.path,
                result: CallResult::Refused(why),
                removed: 0,
            };
            agents.record(agent, &call);
            send_msg(
                outgoing,
                &ToAgent::Reset {
                    stream,
                    why: map_refused(why, Some(&head.host)),
                },
            )
            .await;
            return;
        }
    };

    // Race outbound HTTP execution against `lease.ended()` so Stop Agents or approval
    // revocation immediately drops the future and aborts the connection.
    let outcome = tokio::select! {
        biased;
        () = lease.ended() => {
            let call = AgentCall {
                machine_id: &agent.id,
                handle: Some(entry.bound.handle.as_str()),
                method: &head.method,
                host: &head.host,
                path: &head.path,
                result: CallResult::Refused(Refused::Stopped),
                removed: 0,
            };
            agents.record(agent, &call);
            send_msg(
                outgoing,
                &ToAgent::Reset {
                    stream,
                    why: Refusal::HolderStopped,
                },
            )
            .await;
            return;
        }
        res = engine.execute_http(registry, &agent.id, run, head, body, now_unix) => res,
    };

    match outcome {
        Ok(exec) => {
            let call = AgentCall {
                machine_id: &agent.id,
                handle: exec.audit.handle.as_ref().map(SecretHandle::as_str),
                method: &exec.audit.method,
                host: &exec.audit.host,
                path: &exec.audit.path_no_query,
                result: CallResult::Answered(exec.head.status),
                removed: u32::try_from(exec.audit.redactions).unwrap_or(u32::MAX),
            };
            agents.record(agent, &call);

            send_msg(
                outgoing,
                &ToAgent::Response {
                    stream,
                    head: exec.head,
                },
            )
            .await;
            if !exec.body.is_empty() {
                let chunks: Vec<&[u8]> = exec.body.chunks(MAX_DATA_CHUNK_BYTES).collect();
                let last_idx = chunks.len().saturating_sub(1);
                for (idx, chunk) in chunks.into_iter().enumerate() {
                    send_msg(
                        outgoing,
                        &ToAgent::Data {
                            stream,
                            bytes: chunk.to_vec(),
                            last: idx == last_idx,
                        },
                    )
                    .await;
                }
            }
        }
        Err(HolderError::Refused { refusal, audit }) => {
            let result = map_audit_result(&audit.result);
            let call = AgentCall {
                machine_id: &agent.id,
                handle: audit.handle.as_ref().map(SecretHandle::as_str),
                method: &audit.method,
                host: &audit.host,
                path: &audit.path_no_query,
                result,
                removed: u32::try_from(audit.redactions).unwrap_or(u32::MAX),
            };
            agents.record(agent, &call);
            send_msg(
                outgoing,
                &ToAgent::Reset {
                    stream,
                    why: refusal,
                },
            )
            .await;
        }
    }
}

fn issue_grants(
    agents: &AgentService,
    registry: &mut PlaceholderRegistry,
    agent: &AgentId,
    run: RunId,
    approved: Vec<Granted>,
) -> Vec<GrantInfo> {
    let now_unix = now_unix_secs();
    let mut out = Vec::new();
    for g in approved {
        let Ok(handle) = SecretHandle::parse(&g.login.handle) else {
            continue;
        };
        let Some(first_site) = g.hosts.first() else {
            continue;
        };
        let (first_host, first_port) = split_site(first_site);
        let Ok(lease) = agents.authorize(
            &agent.id,
            run,
            &g.login.handle,
            first_host,
            first_port,
            g.access,
        ) else {
            continue;
        };

        let svc = resolve_service(g.login.facts.service.as_deref(), &g.hosts);
        let place = svc.map_or_else(
            || {
                if lease.login.username.is_some() {
                    SecretPlace::Basic
                } else {
                    SecretPlace::Bearer
                }
            },
            KnownService::secret_place,
        );
        let expires_at_unix = g
            .ends_at
            .and_then(|ms| u64::try_from(ms / 1000).ok())
            .unwrap_or_else(|| now_unix.saturating_add(DEFAULT_PLACEHOLDER_TTL_SECS));

        let bound = BoundSecret {
            handle: handle.clone(),
            login_name: g.login.facts.name.clone(),
            service_id: svc.map(|s| s.id.to_owned()).or(g.login.facts.service),
            hosts: g.hosts.clone(),
            allowed_port: first_port,
            place: place.clone(),
            access_level: map_access_out(g.access),
            graphql_path: svc.and_then(|s| s.graphql_path).map(str::to_owned),
            allow_private_addrs: false,
            username: lease.login.username.clone(),
            secret: lease.login.secret.clone(),
            expires_at_unix,
        };

        let Ok(placeholder) = registry.issue(agent.id.clone(), run, bound) else {
            continue;
        };

        out.push(GrantInfo {
            handle,
            placeholder,
            hosts: g.hosts,
            place,
            access: map_access_out(g.access),
            expires_at_unix,
            env_vars: svc
                .map(|s| s.env_vars.iter().map(|v| (*v).to_owned()).collect())
                .unwrap_or_default(),
            base_url_env_vars: svc
                .map(|s| {
                    s.base_url_env_vars
                        .iter()
                        .map(|v| (*v).to_owned())
                        .collect()
                })
                .unwrap_or_default(),
        });
    }
    out
}

fn resolve_service(service_hint: Option<&str>, hosts: &[String]) -> Option<&'static KnownService> {
    if let Some(id) = service_hint
        && let Some(svc) = find_service_by_id(id)
    {
        return Some(svc);
    }
    hosts.iter().find_map(|h| find_service_by_host(h))
}

fn split_site(site: &str) -> (&str, u16) {
    if let Some((h, p)) = site.rsplit_once(':')
        && !h.is_empty()
        && let Ok(port) = p.parse::<u16>()
    {
        return (h, port);
    }
    (site, 443)
}

fn now_unix_secs() -> u64 {
    u64::try_from(now_ms() / 1000).unwrap_or(0)
}

fn id_to_stream(id: u64) -> u32 {
    u32::try_from(id).unwrap_or(u32::MAX)
}

const fn map_access_in(access: AccessLevel) -> Access {
    match access {
        AccessLevel::Read => Access::Read,
        AccessLevel::ReadWrite => Access::ReadAndChange,
    }
}

const fn map_access_out(access: Access) -> AccessLevel {
    match access {
        Access::Read => AccessLevel::Read,
        Access::ReadAndChange => AccessLevel::ReadWrite,
    }
}

fn map_refused(why: Refused, host: Option<&str>) -> Refusal {
    match why {
        Refused::NotApproved => Refusal::Unapproved,
        Refused::Denied => Refusal::DeniedByUser,
        Refused::Waiting => Refusal::WaitingForUser,
        Refused::TooOften => Refusal::RateLimited,
        Refused::TooMany => Refusal::ProtocolViolation {
            detail: "too many logins in one request".to_owned(),
        },
        Refused::OnlyReading => Refusal::AccessLevelInsufficient {
            required: AccessLevel::ReadWrite,
        },
        Refused::OtherHost => Refusal::HostNotAllowed {
            host: host.unwrap_or_default().to_owned(),
        },
        Refused::Locked => Refusal::HolderLocked,
        Refused::Stopped => Refusal::HolderStopped,
    }
}

fn map_audit_result(result: &str) -> CallResult {
    match result {
        "access_insufficient" => CallResult::Refused(Refused::OnlyReading),
        "host_not_allowed" | "port_not_allowed" => CallResult::Refused(Refused::OtherHost),
        "dns_failed" | "upstream_failed" | "upstream_body_failed" => CallResult::Failed,
        _ => CallResult::Blocked,
    }
}

async fn send_msg(tx: &tokio::sync::mpsc::Sender<Vec<u8>>, msg: &ToAgent) {
    if let Ok(encoded) = encode_to_agent(msg) {
        let _ = tx.send(encoded).await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_browser_fill(
    agents: &AgentService,
    bridge: Option<&Bridge>,
    agent: &AgentId,
    outgoing: &tokio::sync::mpsc::Sender<Vec<u8>>,
    id: u64,
    run: RunId,
    key: &SecretHandle,
    target: &BrowserTarget,
) {
    let stream = id_to_stream(id);
    let parsed = url::Url::parse(&target.origin).ok();
    let Some((host, port)) = parsed.and_then(|u| {
        let scheme = u.scheme();
        let host = u.host_str()?.to_ascii_lowercase();
        let secure =
            scheme == "https" || (scheme == "http" && (host == "localhost" || host == "127.0.0.1"));
        if !secure {
            return None;
        }
        let port = u.port_or_known_default().unwrap_or(443);
        Some((host, port))
    }) else {
        send_msg(
            outgoing,
            &ToAgent::Reset {
                stream,
                why: Refusal::ProtocolViolation {
                    detail: "invalid or insecure browser fill origin".to_owned(),
                },
            },
        )
        .await;
        return;
    };

    // Browser sign-in grants full session control, so require `ReadAndChange`
    // (matching `oriel-extension`'s grant check).
    let mut lease = match agents.authorize(
        &agent.id,
        run,
        key.as_str(),
        &host,
        port,
        Access::ReadAndChange,
    ) {
        Ok(lease) => lease,
        Err(why) => {
            let call = AgentCall {
                machine_id: &agent.id,
                handle: Some(key.as_str()),
                method: "BROWSER_FILL",
                host: &host,
                path: "/agent/fill",
                result: CallResult::Refused(why),
                removed: 0,
            };
            agents.record(agent, &call);
            send_msg(
                outgoing,
                &ToAgent::Reset {
                    stream,
                    why: map_refused(why, Some(&host)),
                },
            )
            .await;
            return;
        }
    };

    let Some(bridge) = bridge else {
        send_msg(
            outgoing,
            &ToAgent::Reset {
                stream,
                why: Refusal::Internal {
                    detail: "browser bridge is not attached".to_owned(),
                },
            },
        )
        .await;
        return;
    };

    let fields: Vec<FieldKind> = if target.fields.is_empty() {
        vec![FieldKind::Username, FieldKind::Password]
    } else {
        target
            .fields
            .iter()
            .filter_map(|f| match f.to_ascii_lowercase().as_str() {
                "username" => Some(FieldKind::Username),
                "password" => Some(FieldKind::Password),
                "totp" => Some(FieldKind::Totp),
                "api_key" => Some(FieldKind::ApiKey),
                "custom_field" => Some(FieldKind::CustomField),
                _ => None,
            })
            .collect()
    };

    let item_id = lease.login.facts.item_id.clone();
    let outcome = tokio::select! {
        biased;
        () = lease.ended() => {
            send_msg(
                outgoing,
                &ToAgent::Reset {
                    stream,
                    why: Refusal::HolderStopped,
                },
            )
            .await;
            return;
        }
        res = bridge.agent_fill(
            &agent.id,
            key.as_str(),
            &item_id,
            &target.origin,
            &host,
            fields,
        ) => res,
    };

    match outcome {
        Ok(AgentFillOutcome::Ok {
            origin,
            filled_field_kinds,
            submitted,
            ..
        }) => {
            let call = AgentCall {
                machine_id: &agent.id,
                handle: Some(key.as_str()),
                method: "BROWSER_FILL",
                host: &host,
                path: "/agent/fill",
                result: CallResult::Answered(200),
                removed: 0,
            };
            agents.record(agent, &call);
            let field_names = filled_field_kinds
                .into_iter()
                .map(|k| match k {
                    FieldKind::Username => "username".to_owned(),
                    FieldKind::Password => "password".to_owned(),
                    FieldKind::Totp => "totp".to_owned(),
                    FieldKind::ApiKey => "api_key".to_owned(),
                    FieldKind::CustomField => "custom_field".to_owned(),
                })
                .collect();
            send_msg(
                outgoing,
                &ToAgent::BrowserFilled {
                    id,
                    origin,
                    fields: field_names,
                    submitted,
                },
            )
            .await;
        }
        Ok(AgentFillOutcome::Err { code }) => {
            let why = match code {
                AgentFillErrorCode::OriginMismatch => {
                    Refusal::HostNotAllowed { host: host.clone() }
                }
                AgentFillErrorCode::VaultLocked => Refusal::HolderLocked,
                AgentFillErrorCode::GrantExpired => Refusal::RunEnded,
                AgentFillErrorCode::PolicyDenied => Refusal::DeniedByUser,
                _ => Refusal::UpstreamFailed {
                    detail: format!("browser fill failed: {code:?}"),
                },
            };
            let call = AgentCall {
                machine_id: &agent.id,
                handle: Some(key.as_str()),
                method: "BROWSER_FILL",
                host: &host,
                path: "/agent/fill",
                result: CallResult::Blocked,
                removed: 0,
            };
            agents.record(agent, &call);
            send_msg(outgoing, &ToAgent::Reset { stream, why }).await;
        }
        Err(detail) => {
            let call = AgentCall {
                machine_id: &agent.id,
                handle: Some(key.as_str()),
                method: "BROWSER_FILL",
                host: &host,
                path: "/agent/fill",
                result: CallResult::Failed,
                removed: 0,
            };
            agents.record(agent, &call);
            send_msg(
                outgoing,
                &ToAgent::Reset {
                    stream,
                    why: Refusal::UpstreamFailed {
                        detail: detail.to_owned(),
                    },
                },
            )
            .await;
        }
    }
}

fn header_matches_placeholder(
    header_name: &str,
    header_value: &str,
    placeholder: &str,
    place: &SecretPlace,
) -> bool {
    match place {
        SecretPlace::Bearer => {
            header_name.eq_ignore_ascii_case("authorization")
                && header_value
                    .trim()
                    .strip_prefix("Bearer ")
                    .or_else(|| header_value.trim().strip_prefix("bearer "))
                    .or_else(|| header_value.trim().strip_prefix("token "))
                    .is_some_and(|tok| tok.trim() == placeholder)
        }
        SecretPlace::Basic => {
            if !header_name.eq_ignore_ascii_case("authorization") {
                return false;
            }
            let Some(b64) = header_value
                .trim()
                .strip_prefix("Basic ")
                .or_else(|| header_value.trim().strip_prefix("basic "))
            else {
                return false;
            };
            let Ok(decoded) = STANDARD.decode(b64.trim()) else {
                return false;
            };
            let Ok(text) = std::str::from_utf8(&decoded) else {
                return false;
            };
            text.split_once(':')
                .is_some_and(|(_, pass)| pass == placeholder)
        }
        SecretPlace::Header(bound_name) => {
            header_name.eq_ignore_ascii_case(bound_name) && header_value.trim() == placeholder
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_bearer_basic_and_custom_header_placeholders() {
        let ph = "ghp_0123456789abcdef0123456789abcdef0000";

        assert!(header_matches_placeholder(
            "Authorization",
            &format!("Bearer {ph}"),
            ph,
            &SecretPlace::Bearer
        ));
        assert!(header_matches_placeholder(
            "authorization",
            &format!("token {ph}"),
            ph,
            &SecretPlace::Bearer
        ));
        assert!(!header_matches_placeholder(
            "X-Other",
            &format!("Bearer {ph}"),
            ph,
            &SecretPlace::Bearer
        ));

        let basic = format!("Basic {}", STANDARD.encode(format!("git:{ph}")));
        assert!(header_matches_placeholder(
            "Authorization",
            &basic,
            ph,
            &SecretPlace::Basic
        ));
        let wrong_basic = format!("Basic {}", STANDARD.encode(format!("{ph}:other")));
        assert!(!header_matches_placeholder(
            "Authorization",
            &wrong_basic,
            ph,
            &SecretPlace::Basic
        ));

        assert!(header_matches_placeholder(
            "x-api-key",
            ph,
            ph,
            &SecretPlace::Header("x-api-key".to_owned())
        ));
        assert!(!header_matches_placeholder(
            "x-wrong",
            ph,
            ph,
            &SecretPlace::Header("x-api-key".to_owned())
        ));
    }
}
