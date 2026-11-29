//! Which providers pi can use with an API key, and the models it knows for them.
//!
//! The provider table is pinned to [`super::PI_VERSION`], like the release checksums: each entry is
//! the environment variable pi reads and the pi provider ids that variable unlocks. Providers that
//! need OAuth (GitHub Copilot), several variables or ambient cloud credentials (Bedrock, Vertex,
//! Azure) are left out. Verify the table after a pi upgrade with
//! `cargo test -p tuttofare-server -- --ignored real_pi`.
//!
//! The models come from pi itself: one short-lived `pi --mode rpc` with a placeholder for every key
//! answers `get_available_models` from its bundled catalog, offline.

use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::{RpcError, Runtime, RuntimeError, SpawnOptions};

#[derive(Debug, Clone, Copy)]
pub struct BuiltinProvider {
    /// The variable pi reads the key from, and the secret that holds it.
    pub env_var: &'static str,
    pub name: &'static str,
    /// The pi provider ids (the `provider` in `provider/model`) the key unlocks.
    pub pi_ids: &'static [&'static str],
}

const fn provider(
    env_var: &'static str,
    name: &'static str,
    pi_ids: &'static [&'static str],
) -> BuiltinProvider {
    BuiltinProvider {
        env_var,
        name,
        pi_ids,
    }
}

/// API-key providers of pi 1.6.0, from its `docs/providers.md`.
pub const BUILTIN_PROVIDERS: &[BuiltinProvider] = &[
    provider("ANTHROPIC_API_KEY", "Anthropic", &["anthropic"]),
    provider("OPENAI_API_KEY", "OpenAI", &["openai"]),
    provider("GEMINI_API_KEY", "Google Gemini", &["google"]),
    provider("XAI_API_KEY", "xAI", &["xai"]),
    provider("OPENROUTER_API_KEY", "OpenRouter", &["openrouter"]),
    provider("MISTRAL_API_KEY", "Mistral", &["mistral"]),
    provider("DEEPSEEK_API_KEY", "DeepSeek", &["deepseek"]),
    provider("GROQ_API_KEY", "Groq", &["groq"]),
    provider("CEREBRAS_API_KEY", "Cerebras", &["cerebras"]),
    provider("FIREWORKS_API_KEY", "Fireworks", &["fireworks"]),
    provider("TOGETHER_API_KEY", "Together AI", &["together"]),
    provider("BASETEN_API_KEY", "Baseten", &["baseten"]),
    provider("HF_TOKEN", "Hugging Face", &["huggingface"]),
    provider("NVIDIA_API_KEY", "NVIDIA NIM", &["nvidia"]),
    provider(
        "AI_GATEWAY_API_KEY",
        "Vercel AI Gateway",
        &["vercel-ai-gateway"],
    ),
    provider(
        "OPENCODE_API_KEY",
        "OpenCode Zen and Go",
        &["opencode", "opencode-go"],
    ),
    provider("RADIUS_API_KEY", "Radius", &["radius"]),
    provider("META_API_KEY", "Meta", &["meta"]),
    provider(
        "MOONSHOT_API_KEY",
        "Moonshot AI",
        &["moonshotai", "moonshotai-cn"],
    ),
    provider("KIMI_API_KEY", "Kimi For Coding", &["kimi-coding"]),
    provider("MINIMAX_API_KEY", "MiniMax", &["minimax"]),
    provider("MINIMAX_CN_API_KEY", "MiniMax (China)", &["minimax-cn"]),
    provider("ZAI_API_KEY", "ZAI Coding Plan (Global)", &["zai"]),
    provider(
        "ZAI_CODING_CN_API_KEY",
        "ZAI Coding Plan (China)",
        &["zai-coding-cn"],
    ),
    provider("ANT_LING_API_KEY", "Ant Ling", &["ant-ling"]),
    provider("XIAOMI_API_KEY", "Xiaomi MiMo", &["xiaomi"]),
    provider(
        "XIAOMI_TOKEN_PLAN_CN_API_KEY",
        "Xiaomi MiMo Token Plan (China)",
        &["xiaomi-token-plan-cn"],
    ),
    provider(
        "XIAOMI_TOKEN_PLAN_AMS_API_KEY",
        "Xiaomi MiMo Token Plan (Amsterdam)",
        &["xiaomi-token-plan-ams"],
    ),
    provider(
        "XIAOMI_TOKEN_PLAN_SGP_API_KEY",
        "Xiaomi MiMo Token Plan (Singapore)",
        &["xiaomi-token-plan-sgp"],
    ),
    provider(
        "QWEN_TOKEN_PLAN_TEAM_API_KEY",
        "Qwen Token Plan Team",
        &["qwen-token-plan"],
    ),
    provider(
        "QWEN_TOKEN_PLAN_TEAM_CN_API_KEY",
        "Qwen Token Plan Team (China)",
        &["qwen-token-plan-cn"],
    ),
    provider(
        "QWEN_TOKEN_PLAN_INDIVIDUAL_API_KEY",
        "Qwen Token Plan Individual",
        &["qwen-token-plan-individual"],
    ),
    provider(
        "QWEN_TOKEN_PLAN_INDIVIDUAL_CN_API_KEY",
        "Qwen Token Plan Individual (China)",
        &["qwen-token-plan-individual-cn"],
    ),
];

/// The built-in provider that serves `pi_id`, if any.
#[must_use]
pub fn builtin_for(pi_id: &str) -> Option<&'static BuiltinProvider> {
    BUILTIN_PROVIDERS
        .iter()
        .find(|provider| provider.pi_ids.contains(&pi_id))
}

/// One model pi knows.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CatalogModel {
    /// The pi provider id, such as `anthropic`.
    pub provider: String,
    /// The model id, such as `claude-sonnet-5-5`.
    pub id: String,
    pub name: String,
    pub context_window: Option<u64>,
    /// Whether the model supports thinking levels.
    pub reasoning: bool,
    /// Whether the model accepts images.
    pub images: bool,
}

impl CatalogModel {
    fn from_pi(model: &Value) -> Option<Self> {
        Some(Self {
            provider: model["provider"].as_str()?.to_owned(),
            id: model["id"].as_str()?.to_owned(),
            name: model["name"]
                .as_str()
                .or_else(|| model["id"].as_str())?
                .to_owned(),
            context_window: model["contextWindow"].as_u64(),
            reasoning: model["reasoning"].as_bool().unwrap_or(false),
            images: model["input"]
                .as_array()
                .is_some_and(|input| input.iter().any(|kind| kind == "image")),
        })
    }
}

/// Asks a throwaway pi for its model catalog. Placeholders stand in for every key; pi runs offline
/// and never calls a provider to list models.
pub(super) async fn load(runtime: &Runtime) -> Result<Vec<CatalogModel>, RuntimeError> {
    let home = std::env::temp_dir().join(format!("tuttofare-catalog-{}", uuid::Uuid::now_v7()));
    let options = SpawnOptions {
        name: "catalog".into(),
        workdir: home.clone(),
        home: home.clone(),
        session_dir: None,
        args: Vec::new(),
        env: BUILTIN_PROVIDERS
            .iter()
            .map(|provider| (provider.env_var.to_owned(), "catalog-only".to_owned()))
            .collect(),
    };
    let result = async {
        let pi = runtime.spawn(options).await?;
        let reply = tokio::time::timeout(
            Duration::from_secs(30),
            pi.request(json!({"type": "get_available_models"})),
        )
        .await
        .unwrap_or(Err(RpcError::Closed));
        if let Err(error) = pi.shutdown(Duration::from_secs(5)).await {
            tracing::warn!(%error, "could not stop the catalog's pi");
        }
        let data = reply?;
        Ok(data
            .get("models")
            .and_then(Value::as_array)
            .map_or_default(|models| models.iter().filter_map(CatalogModel::from_pi).collect()))
    }
    .await;
    if let Err(error) = tokio::fs::remove_dir_all(&home).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(path = %home.display(), %error, "could not remove the catalog's pi home");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pi_id_has_one_provider() {
        let mut seen = std::collections::HashSet::new();
        for provider in BUILTIN_PROVIDERS {
            for id in provider.pi_ids {
                assert!(seen.insert(*id), "{id} is listed twice");
            }
        }
        assert_eq!(
            builtin_for("opencode-go").unwrap().env_var,
            "OPENCODE_API_KEY"
        );
        assert!(builtin_for("ollama").is_none());
    }

    #[test]
    fn reads_pi_models() {
        let model = CatalogModel::from_pi(&json!({
            "provider": "anthropic", "id": "claude-x", "name": "Claude X",
            "contextWindow": 200_000, "reasoning": true, "input": ["text", "image"]
        }))
        .unwrap();
        assert_eq!(model.context_window, Some(200_000));
        assert!(model.reasoning && model.images);
        assert!(CatalogModel::from_pi(&json!({"id": "no-provider"})).is_none());
    }
}
