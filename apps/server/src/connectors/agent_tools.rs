//! The connector tools of agents: find a connector, turn one of the space's on for themselves,
//! or add one to the space as a person would, each once a person approves.
//!
//! Agents never handle credentials. They propose a connector without its secrets; the question
//! that asks for approval carries fields for the secret inputs and header values, which the person
//! fills in. Adding to the space needs an owner, like the Connectors page; turning an existing
//! connector on needs any member, like the agent's panel. A connector that needs an OAuth sign-in
//! asks for one next, and the agent waits until an owner has signed in or skipped it.
//!
//! Nothing restarts: the agent's `mcp.json` is rewritten and pi reloads once the run settles, so the
//! new tools arrive in its next turn.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::routes::{CreateConnectorRequest, from_catalog, insert};
use super::{AuthKind, Exposure, HeaderInput, InputFormat, Row};
use crate::agents::{AgentRecord, InputField, Question, SIGNED_IN, Supervisor};
use crate::error::{ApiError, ApiResult};

const APPROVE: &str = "Approve";
const DENY: &str = "Deny";
const SKIP: &str = "Skip";
/// The most catalog entries one search returns.
const MAX_CATALOG_RESULTS: usize = 20;

const fn refuse(detail: String) -> ApiError {
    ApiError::BadRequest("invalid_connector", detail)
}

fn not_approved() -> ApiError {
    ApiError::BadRequest(
        "connector_not_approved",
        "The person did not approve this. Do not try again unless they ask you to.".into(),
    )
}

/// Whether every word of the query appears in `text`. No words match everything.
fn matches(words: &[String], text: &str) -> bool {
    let text = text.to_lowercase();
    words.iter().all(|word| text.contains(word.as_str()))
}

/// Finds connectors for the agent: the space's first, then the catalog's.
///
/// # Errors
///
/// When the space's connectors cannot be read. A catalog that cannot be fetched is reported in
/// the result instead.
pub(crate) async fn search_connectors(
    agents: &Supervisor,
    agent: &AgentRecord,
    query: &str,
) -> ApiResult<Value> {
    let (db, connectors) = (agents.db(), agents.connectors());
    let words: Vec<String> = query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let used = super::connector_ids_for_agent(db, &agent.id).await?;
    let rows = super::rows(db, &agent.space_id).await?;
    let space: Vec<Value> = rows
        .iter()
        .filter(|row| {
            matches(
                &words,
                &format!("{} {} {} {}", row.slug, row.name, row.description, row.url),
            )
        })
        .map(|row| {
            json!({
                "id": row.slug,
                "name": row.name,
                "description": row.description,
                "url": row.url,
                "auth_kind": row.auth_kind(),
                "ready": row.ready(),
                "enabled_for_you": used.contains(&row.id),
            })
        })
        .collect();
    let mut result = Map::new();
    let nothing_here = space.is_empty();
    result.insert("space".into(), json!(space));
    match connectors.catalog().await {
        Ok(entries) => {
            let found: Vec<&super::catalog::Entry> = entries
                .iter()
                .filter(|entry| {
                    let view = &entry.view;
                    matches(
                        &words,
                        &format!(
                            "{} {} {} {}",
                            view.id, view.name, view.description, view.url
                        ),
                    )
                })
                .collect();
            let catalog: Vec<Value> = found
                .iter()
                .take(MAX_CATALOG_RESULTS)
                .map(|entry| catalog_result(&entry.view, &rows))
                .collect();
            if nothing_here && catalog.is_empty() {
                result.insert(
                    "note".into(),
                    json!(
                        "Nothing matches. Try other words, or find the server's streamable HTTP \
                         URL in its documentation and add it by hand with add_connector."
                    ),
                );
            }
            result.insert("catalog".into(), json!(catalog));
            if let Some(more) = found
                .len()
                .checked_sub(MAX_CATALOG_RESULTS)
                .filter(|&n| n > 0)
            {
                result.insert("catalog_more".into(), json!(more));
            }
        }
        Err(error) => {
            result.insert("catalog".into(), json!([]));
            result.insert("catalog_unavailable".into(), json!(error.to_string()));
        }
    }
    Ok(Value::Object(result))
}

fn catalog_result(view: &super::CatalogEntry, rows: &[Row]) -> Value {
    let installed_as: Vec<&str> = rows
        .iter()
        .filter(|row| row.catalog_id.as_deref() == Some(view.id.as_str()))
        .map(|row| row.slug.as_str())
        .collect();
    let inputs: Vec<Value> = view
        .inputs
        .iter()
        .map(|input| {
            json!({
                "name": input.name,
                "title": input.title,
                "description": input.description,
                "required": input.required,
                // The person enters these; the agent leaves them out.
                "secret": input.format == Some(InputFormat::Password),
                "options": input.options,
                "default": input.default,
            })
        })
        .collect();
    json!({
        "catalog_id": view.id,
        "name": view.name,
        "description": view.description,
        "homepage": view.homepage,
        "url": view.url,
        "auth_kind": view.auth_kind,
        "inputs": inputs,
        "installed_as": installed_as,
    })
}

/// Turns a connector of the space on for the agent once a person approves, then asks for a
/// sign-in if it needs one.
///
/// # Errors
///
/// When there is no such connector or the person does not approve.
pub(crate) async fn use_connector(
    agents: &Supervisor,
    agent: &AgentRecord,
    id: &str,
) -> ApiResult<Value> {
    let db = agents.db();
    let id = id.trim();
    let row = super::rows(db, &agent.space_id)
        .await?
        .into_iter()
        .find(|row| row.slug == id)
        .ok_or_else(|| {
            refuse(format!(
                "The space has no connector `{id}`. Call search_connectors to find one."
            ))
        })?;
    let used = super::connector_ids_for_agent(db, &agent.id).await?;
    if !used.contains(&row.id) {
        let message = if row.description.is_empty() {
            row.url.clone()
        } else {
            format!("{}\n\n{}", row.description, row.url)
        };
        let question = Question {
            title: format!("{} wants to use the connector “{}”", agent.name, row.name),
            message: Some(message),
            options: vec![APPROVE.into(), DENY.into()],
            ..Question::default()
        };
        let approved = agents
            .ask(&agent.id, question)
            .await
            .is_some_and(|answer| answer.choice == APPROVE);
        if !approved {
            return Err(not_approved());
        }
        super::add_agent_connector(db, &agent.id, &row.id).await?;
        refresh_later(agents, &agent.id);
    }
    let ready = ensure_signed_in(agents, agent, &row.id, &row.name).await?;
    Ok(outcome(&row.slug, &row.name, "enabled", ready))
}

/// A connector as the agent describes it to [`add_connector`]: a catalog entry and its inputs,
/// or the server by hand.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct AddParams {
    catalog_id: Option<String>,
    /// For a catalog entry: values of its inputs, by name, except the secret ones.
    #[serde(default)]
    inputs: Map<String, Value>,
    /// The server name agents see (tools are `mcp__<id>__<tool>`). Chosen when omitted.
    id: Option<String>,
    name: Option<String>,
    url: Option<String>,
    description: Option<String>,
    auth_kind: Option<AuthKind>,
    /// For `headers`: the names of the headers the server wants. The person enters the values.
    #[serde(default)]
    header_names: Vec<String>,
    oauth_scope: Option<String>,
    oauth_client_id: Option<String>,
    exposure: Option<Exposure>,
}

impl AddParams {
    const fn by_hand(&self) -> bool {
        self.url.is_some()
            || self.description.is_some()
            || self.auth_kind.is_some()
            || !self.header_names.is_empty()
            || self.oauth_scope.is_some()
            || self.oauth_client_id.is_some()
            || self.exposure.is_some()
    }
}

/// What the agent proposes, ready to ask about and then create.
struct Proposal {
    name: String,
    slug: String,
    summary: String,
    fields: Vec<InputField>,
    build: Build,
}

enum Build {
    Catalog {
        entry: Box<super::catalog::Entry>,
        inputs: Map<String, Value>,
    },
    ByHand(CreateConnectorRequest),
}

/// Adds a connector to the space and turns it on for the agent, once an owner approves and fills
/// in its secrets. Asks for a sign-in after that when it needs one.
///
/// # Errors
///
/// When the proposal is invalid, the space already has that connector, the person does not
/// approve, or what they entered does not fit.
pub(crate) async fn add_connector(
    agents: &Supervisor,
    agent: &AgentRecord,
    params: AddParams,
) -> ApiResult<Value> {
    let (db, connectors) = (agents.db(), agents.connectors());
    let rows = super::rows(db, &agent.space_id).await?;
    let proposal = match params.catalog_id.clone() {
        Some(catalog_id) => {
            if params.by_hand() {
                return Err(refuse(
                    "Give either catalog_id with its inputs, or the connector by hand (url, \
                     name, auth_kind), not both."
                        .into(),
                ));
            }
            let entries = connectors.catalog().await?;
            let entry = entries
                .iter()
                .find(|entry| entry.view.id == catalog_id.trim())
                .ok_or_else(|| {
                    refuse(format!(
                        "The catalog has no `{catalog_id}`. Call search_connectors to find one."
                    ))
                })?;
            from_entry(entry.clone(), params, &rows)?
        }
        None => by_hand(params, &rows)?,
    };

    let message = format!(
        "{}\n\nIt is added to the space and turned on for {}.",
        proposal.summary, agent.name
    );
    let question = Question {
        title: format!(
            "{} wants to add the connector “{}”",
            agent.name, proposal.name
        ),
        message: Some(message),
        options: vec![APPROVE.into(), DENY.into()],
        fields: proposal.fields,
        owners_only: true,
        sign_in_connector_id: None,
    };
    let answer = agents
        .ask(&agent.id, question)
        .await
        .filter(|answer| answer.choice == APPROVE)
        .ok_or_else(not_approved)?;

    let (request, origin) = match proposal.build {
        Build::Catalog { entry, mut inputs } => {
            for (name, value) in answer.fields {
                if value.trim().is_empty() {
                    inputs.remove(&name);
                } else {
                    inputs.insert(name, Value::String(value));
                }
            }
            let request = from_catalog(&entry, &inputs, Some(proposal.name), Some(proposal.slug))
                .map_err(not_added)?;
            let origin = (entry.view.id.clone(), i64::from(entry.view.version));
            (request, Some(origin))
        }
        Build::ByHand(mut request) => {
            request.headers = request.headers.map(|headers| {
                headers
                    .into_iter()
                    .map(|header| HeaderInput {
                        value: answer.fields.get(&header.name).cloned(),
                        name: header.name,
                    })
                    .collect()
            });
            (request, None)
        }
    };
    let cipher = &connectors.inner.cipher;
    let connector = insert(db, cipher, agent.space_id.clone(), request, origin)
        .await
        .map_err(not_added)?;
    super::add_agent_connector(db, &agent.id, &connector.id).await?;
    refresh_later(agents, &agent.id);
    let ready = ensure_signed_in(agents, agent, &connector.id, &connector.name).await?;
    Ok(outcome(&connector.slug, &connector.name, "added", ready))
}

/// The proposal for a catalog entry. The agent's inputs may not hold secrets.
fn from_entry(
    entry: super::catalog::Entry,
    params: AddParams,
    rows: &[Row],
) -> ApiResult<Proposal> {
    let view = &entry.view;
    if let Some(row) = rows
        .iter()
        .find(|row| row.catalog_id.as_deref() == Some(view.id.as_str()))
    {
        return Err(refuse(format!(
            "The space already has {} as `{}`. Call use_connector with that id instead.",
            row.name, row.slug
        )));
    }
    for name in params.inputs.keys() {
        match view.inputs.iter().find(|input| &input.name == name) {
            None => {
                return Err(refuse(format!(
                    "{} takes no input `{name}`. Its inputs are listed by search_connectors.",
                    view.name
                )));
            }
            Some(input) if input.format == Some(InputFormat::Password) => {
                return Err(refuse(format!(
                    "Leave out `{name}`: it is a secret, and the person enters it themselves."
                )));
            }
            Some(_) => {}
        }
    }
    let fields = view
        .inputs
        .iter()
        .map(|input| InputField {
            name: input.name.clone(),
            label: input.title.clone(),
            description: input.description.clone(),
            secret: input.format == Some(InputFormat::Password),
            required: input.required,
            options: input.options.clone(),
            value: params
                .inputs
                .get(&input.name)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| input.default.clone()),
            placeholder: input.placeholder.clone(),
        })
        .collect();
    let slug = match params.id {
        Some(id) => super::validate_slug(&id)?,
        None => free_slug(&view.id, rows),
    };
    let name = params
        .name
        .map_or_else(|| Ok(view.name.clone()), |name| super::validate_name(&name))?;
    let summary = format!(
        "{}\n\nFrom the catalog. Connects to {}. {}",
        view.description,
        view.url,
        auth_summary(view.auth_kind, &view.header_names)
    );
    let inputs = params.inputs;
    Ok(Proposal {
        name,
        slug,
        summary,
        fields,
        build: Build::Catalog {
            entry: Box::new(entry),
            inputs,
        },
    })
}

/// The proposal for a server described by hand. Header values are left for the person.
fn by_hand(params: AddParams, rows: &[Row]) -> ApiResult<Proposal> {
    if !params.inputs.is_empty() {
        return Err(refuse(
            "inputs are for catalog entries. Give catalog_id too, or leave inputs out.".into(),
        ));
    }
    let missing = |what: &str| {
        refuse(format!(
            "Give the connector's {what}, or a catalog_id instead."
        ))
    };
    let name = super::validate_name(params.name.as_deref().ok_or_else(|| missing("name"))?)?;
    let url = super::validate_url(params.url.as_deref().ok_or_else(|| missing("url"))?)?;
    if let Some(row) = rows.iter().find(|row| row.url == url) {
        return Err(refuse(format!(
            "The space already has {url} as `{}`. Call use_connector with that id instead.",
            row.slug
        )));
    }
    let auth_kind = params
        .auth_kind
        .ok_or_else(|| missing("auth_kind (none, headers or oauth)"))?;
    let description = super::validate_description(params.description.as_deref().unwrap_or(""))?;
    let headers = header_inputs(auth_kind, &params.header_names)?;
    let (oauth_client_id, oauth_scope) = if auth_kind == AuthKind::OAuth {
        (
            super::validate_client_id(params.oauth_client_id.as_deref())?,
            super::validate_scope(params.oauth_scope.as_deref())?,
        )
    } else {
        (None, None)
    };
    let slug = match params.id {
        Some(id) => super::validate_slug(&id)?,
        None => free_slug(&super::slug_from(&name), rows),
    };
    let host = reqwest::Url::parse(&url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_default();
    let fields = headers
        .iter()
        .flatten()
        .map(|header| InputField {
            name: header.name.clone(),
            label: header.name.clone(),
            description: Some(format!(
                "Sent with every request to {host}, stored encrypted."
            )),
            secret: true,
            required: true,
            options: Vec::new(),
            value: None,
            placeholder: None,
        })
        .collect();
    let header_names: Vec<String> = headers
        .iter()
        .flatten()
        .map(|header| header.name.clone())
        .collect();
    let how = format!(
        "Added by hand. Connects to {url}. {}",
        auth_summary(auth_kind, &header_names)
    );
    let summary = if description.is_empty() {
        how
    } else {
        format!("{description}\n\n{how}")
    };
    let request = CreateConnectorRequest {
        name: name.clone(),
        slug: Some(slug.clone()),
        url,
        description: Some(description),
        exposure: params.exposure,
        auth_kind,
        headers,
        oauth_client_id,
        oauth_client_secret: None,
        oauth_scope,
    };
    Ok(Proposal {
        name,
        slug,
        summary,
        fields,
        build: Build::ByHand(request),
    })
}

/// The headers to ask the person for: checked names without values.
fn header_inputs(kind: AuthKind, names: &[String]) -> ApiResult<Option<Vec<HeaderInput>>> {
    match kind {
        AuthKind::Headers if names.is_empty() => Err(refuse(
            "Name the headers the server wants in header_names, such as [\"Authorization\"]."
                .into(),
        )),
        AuthKind::Headers => {
            // Checks the names; the person enters the values.
            let probes: Vec<HeaderInput> = names
                .iter()
                .map(|name| HeaderInput {
                    name: name.trim().to_owned(),
                    value: Some("x".into()),
                })
                .collect();
            Ok(Some(
                super::merge_headers(&probes, &[])?
                    .into_iter()
                    .map(|header| HeaderInput {
                        name: header.name,
                        value: None,
                    })
                    .collect(),
            ))
        }
        _ if !names.is_empty() => Err(refuse(
            "header_names are only for auth_kind headers.".into(),
        )),
        _ => Ok(None),
    }
}

fn auth_summary(kind: AuthKind, header_names: &[String]) -> String {
    match kind {
        AuthKind::None => "It needs no credentials.".into(),
        AuthKind::Headers => format!("It sends {}, stored encrypted.", header_names.join(", ")),
        AuthKind::OAuth => "An owner signs in to it next.".into(),
    }
}

/// `base`, else `<base>-2` … `<base>-99`, whichever the space has not used (`base` when all are,
/// which creating then reports as taken).
fn free_slug(base: &str, rows: &[Row]) -> String {
    let taken = |slug: &str| rows.iter().any(|row| row.slug == slug);
    if !taken(base) {
        return base.to_owned();
    }
    let stem: String = base.chars().take(37).collect();
    (2..100)
        .map(|n| format!("{stem}-{n}"))
        .find(|slug| !taken(slug))
        .unwrap_or_else(|| base.to_owned())
}

/// An error from creating the connector after the person approved it, worded for the agent.
fn not_added(error: ApiError) -> ApiError {
    match error {
        ApiError::BadRequest(code, detail) => ApiError::BadRequest(
            code,
            format!(
                "The connector was not added: {detail} Ask the person to check what they entered."
            ),
        ),
        ApiError::Conflict(code, detail) => ApiError::Conflict(
            code,
            format!("The connector was not added: {detail} Pick another id."),
        ),
        other => other,
    }
}

/// Whether the connector can be used: at once when it is ready, else once an owner signs in
/// from the question this asks. `false` when they skip it or the question goes away.
///
/// Readiness is read now, not from before the approval, and once more after the question is up:
/// a sign-in that finished in between found no question to answer, so it is answered here.
async fn ensure_signed_in(
    agents: &Supervisor,
    agent: &AgentRecord,
    connector_id: &str,
    name: &str,
) -> ApiResult<bool> {
    let ready = || async {
        Ok::<_, ApiError>(
            super::get(agents.db(), connector_id)
                .await?
                .is_some_and(|row| row.ready()),
        )
    };
    if ready().await? {
        return Ok(true);
    }
    let question = Question {
        title: format!("Sign in to {name} so {} can use it", agent.name),
        message: Some(format!(
            "{name} uses OAuth: an owner signs in on its own page. {} waits until then.",
            agent.name
        )),
        options: vec![SKIP.into()],
        owners_only: true,
        sign_in_connector_id: Some(connector_id.to_owned()),
        ..Question::default()
    };
    let asked = agents.ask(&agent.id, question);
    let recheck = async {
        if ready().await? {
            agents.signed_in(connector_id);
        }
        std::future::pending::<ApiResult<()>>().await
    };
    // Biased: the question is up (the first poll of `asked`) before the recheck reads.
    let answer = tokio::select! {
        biased;
        answer = asked => answer,
        failed = recheck => return failed.map(|()| false),
    };
    Ok(answer.is_some_and(|answer| answer.choice == SIGNED_IN))
}

fn outcome(slug: &str, name: &str, outcome: &str, ready: bool) -> Value {
    let note = if ready {
        format!(
            "Its tools (mcp__{slug}__…) arrive once this turn ends. Tell the person, then end \
             your turn; use them in the next one."
        )
    } else {
        format!(
            "It needs an owner to sign in to {name} in Settings → Connectors. Its tools arrive \
             once someone has and your turn has ended."
        )
    };
    json!({ "id": slug, "name": name, "outcome": outcome, "ready": ready, "note": note })
}

/// Rewrites the agent's `mcp.json` after the tool call is answered, so the reload never waits on
/// the call that caused it.
fn refresh_later(agents: &Supervisor, agent_id: &str) {
    let (agents, ids) = (agents.clone(), vec![agent_id.to_owned()]);
    tokio::spawn(async move { agents.refresh_connectors(&ids).await });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_every_word() {
        let words =
            |query: &str| -> Vec<String> { query.split_whitespace().map(str::to_owned).collect() };
        assert!(matches(&words("linear issues"), "Linear: track issues"));
        assert!(!matches(&words("linear github"), "Linear: track issues"));
        assert!(matches(&[], "anything"));
    }

    #[test]
    fn tells_by_hand_from_catalog() {
        assert!(!AddParams::default().by_hand());
        let params = AddParams {
            url: Some("https://x".into()),
            ..AddParams::default()
        };
        assert!(params.by_hand());
    }
}
