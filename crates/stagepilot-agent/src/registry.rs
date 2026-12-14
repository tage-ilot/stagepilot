//! Shared tool discovery, authorization and output boundary for REST and future transports.

use serde::Serialize;
use serde_json::{json, Map, Value};
use std::{future::Future, pin::Pin, sync::OnceLock};

use crate::tokens::Scope;

pub const MAX_OUTPUT_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Read,
    Setup,
    Blocked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolError {
    NotFound,
    Forbidden,
    InvalidArguments,
    Unavailable,
    /// The request was understood and refused; the reason is plain words the caller can act on.
    Rejected(String),
}

/// Who is calling. Only what a tool needs; never the credential.
#[derive(Clone, Debug)]
pub struct Caller {
    pub token_id: i64,
    pub name: String,
    pub scope: Scope,
}

pub type ToolFuture<'a> = Pin<Box<dyn Future<Output = Result<Value, ToolError>> + Send + 'a>>;

pub trait ToolContext: Send + Sync {
    fn read(&self, caller: &Caller, name: &'static str) -> ToolFuture<'_>;

    /// Tools that prepare or look at proposals. Only `Risk::Setup` tools reach this.
    fn act<'a>(
        &'a self,
        _caller: &'a Caller,
        _name: &'static str,
        _args: Map<String, Value>,
    ) -> ToolFuture<'a> {
        Box::pin(async { Err(ToolError::Unavailable) })
    }
}

pub type Handler =
    for<'a> fn(&'a dyn ToolContext, &'a Caller, Map<String, Value>) -> ToolFuture<'a>;

#[derive(Serialize)]
pub struct ToolSpec {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub scope: Scope,
    pub risk: Risk,
    pub input_schema: Value,
    #[serde(skip)]
    pub handler: Handler,
}

impl ToolSpec {
    pub fn read(
        name: &'static str,
        title: &'static str,
        description: &'static str,
        handler: Handler,
    ) -> Self {
        Self {
            name,
            title,
            description,
            scope: Scope::Read,
            risk: Risk::Read,
            handler,
            input_schema: json!({"type":"object", "properties":{}, "additionalProperties":false}),
        }
    }

    /// An AI-facing tool that only prepares or looks at proposals: needs a `propose` token.
    pub fn setup(
        name: &'static str,
        title: &'static str,
        description: &'static str,
        input_schema: Value,
        handler: Handler,
    ) -> Self {
        Self {
            name,
            title,
            description,
            scope: Scope::Propose,
            risk: Risk::Setup,
            input_schema,
            handler,
        }
    }

    fn permitted(&self, scope: Scope) -> bool {
        self.risk != Risk::Blocked
            && scope.allows(self.scope)
            && (self.risk != Risk::Setup || scope.allows(Scope::Propose))
    }
}

pub struct Registry(Vec<ToolSpec>);

impl Registry {
    pub fn new(tools: Vec<ToolSpec>) -> Self {
        Self(tools)
    }

    pub fn lookup(&self, name: &str) -> Option<&ToolSpec> {
        self.0.iter().find(|tool| tool.name == name)
    }

    pub fn list_for(&self, scope: Scope) -> impl Iterator<Item = &ToolSpec> {
        self.0.iter().filter(move |tool| tool.permitted(scope))
    }

    pub async fn call(
        &self,
        name: &str,
        caller: &Caller,
        ctx: &dyn ToolContext,
        args: Map<String, Value>,
    ) -> Result<Vec<u8>, ToolError> {
        let tool = self.lookup(name).ok_or(ToolError::NotFound)?;
        if !tool.permitted(caller.scope) {
            return Err(ToolError::Forbidden);
        }
        let value = (tool.handler)(ctx, caller, args).await?;
        Ok(encode_output(&value))
    }
}

/// Defense in depth for credential-shaped text, including a bare StagePilot credential.
/// Apply BEFORE shortening externally supplied text so a boundary cannot hide a match.
pub fn safe_text(text: &str) -> String {
    static FORMAT: OnceLock<regex::Regex> = OnceLock::new();
    let regex =
        FORMAT.get_or_init(|| regex::Regex::new(r"spa_[A-Za-z0-9_-]{43}").expect("constant regex"));
    stagepilot_core::redact::redact_text(
        &regex.replace_all(text, stagepilot_core::redact::REDACTED),
    )
}

/// The same two layers every agent response goes through, for text that is stored.
pub fn sanitize(value: &Value) -> Value {
    let mut safe = stagepilot_core::redact::redact_value(value, "");
    redact_agent_formats(&mut safe);
    safe
}

fn redact_agent_formats(value: &mut Value) {
    match value {
        Value::String(text) => *text = safe_text(text),
        Value::Array(items) => items.iter_mut().for_each(redact_agent_formats),
        Value::Object(fields) => fields.values_mut().for_each(redact_agent_formats),
        _ => {}
    }
}

fn encode_output(value: &Value) -> Vec<u8> {
    let mut safe = stagepilot_core::redact::redact_value(value, "");
    redact_agent_formats(&mut safe);
    let bytes = serde_json::to_vec(&safe).expect("JSON value serializes");
    if bytes.len() <= MAX_OUTPUT_BYTES {
        bytes
    } else {
        br#"{"truncated":true}"#.to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Context;
    impl ToolContext for Context {
        fn read(&self, _: &Caller, _: &'static str) -> ToolFuture<'_> {
            panic!("no reads expected")
        }
    }
    fn caller(scope: Scope) -> Caller {
        Caller {
            token_id: 1,
            name: "Test".into(),
            scope,
        }
    }

    #[tokio::test]
    async fn setup_requires_propose_and_blocked_never_runs_or_lists() {
        let mut tool = ToolSpec::read("setup", "Setup", "Test only", |_, _, _| {
            Box::pin(async { Ok(json!({})) })
        });
        // Even with an accidentally broad scope, Setup requires propose.
        tool.risk = Risk::Setup;
        let mut blocked = ToolSpec::read("blocked", "Blocked", "Test only", |_, _, _| {
            panic!("blocked handler ran")
        });
        blocked.risk = Risk::Blocked;
        let registry = Registry::new(vec![tool, blocked]);
        assert_eq!(registry.list_for(Scope::Read).count(), 0);
        assert_eq!(
            registry
                .list_for(Scope::Propose)
                .map(|t| t.name)
                .collect::<Vec<_>>(),
            ["setup"]
        );
        assert_eq!(
            registry
                .call("setup", &caller(Scope::Read), &Context, Map::new())
                .await,
            Err(ToolError::Forbidden)
        );
        assert!(registry
            .call("setup", &caller(Scope::Propose), &Context, Map::new())
            .await
            .is_ok());
        assert_eq!(
            registry
                .call("blocked", &caller(Scope::Propose), &Context, Map::new())
                .await,
            Err(ToolError::Forbidden)
        );
    }

    #[test]
    fn output_is_capped_after_encoding_and_redacted() {
        let result = encode_output(
            &json!({"messages": ["Bearer fake-canary", format!("spa_{}", "A".repeat(43))], "helper_key":"hidden"}),
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&result).unwrap(),
            json!({"messages":["Bearer [REDACTED]", "[REDACTED]"], "helper_key":"[REDACTED]"})
        );
        let big = encode_output(&json!({"title": "\n".repeat(MAX_OUTPUT_BYTES / 2)}));
        assert_eq!(
            serde_json::from_slice::<Value>(&big).unwrap(),
            json!({"truncated":true})
        );
    }
}
