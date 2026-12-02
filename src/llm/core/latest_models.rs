//! REQ-PAP-354 / DET-PAP-347: current versions within established task-policy families.
use super::{LlmError, RoutedProviderCapabilities};
use std::{
    collections::BTreeSet,
    sync::{Arc, RwLock},
};

#[derive(Clone, Default)]
pub(crate) struct LatestModels(Arc<RwLock<Option<BTreeSet<String>>>>);
impl LatestModels {
    pub(crate) fn set(&self, models: &BTreeSet<String>) {
        *self.0.write().expect("latest models lock") = Some(models.clone());
    }
    pub(crate) fn snapshot(&self) -> Self {
        Self(Arc::new(RwLock::new(
            self.0.read().expect("latest models lock").clone(),
        )))
    }
    pub(crate) fn names(&self) -> Option<BTreeSet<String>> {
        self.0.read().expect("latest models lock").clone()
    }
    pub(crate) fn family(id: &str) -> Option<String> {
        let pattern = if id.starts_with("claude-") {
            r"^claude-(haiku|sonnet|opus|fable)-[0-9]+(?:-[0-9]{1,2})?(?:-[0-9]{8})?$"
        } else {
            r"^gpt-[0-9]+(?:\.[0-9]+)?-(luna|terra|sol|astra)(?:-[0-9]{4}-[0-9]{2}-[0-9]{2})?$"
        };
        regex::Regex::new(pattern)
            .expect("policy family pattern")
            .captures(id)
            .map(|parts| parts[1].to_owned())
    }
    pub(crate) fn version(id: &str) -> Vec<u64> {
        let version = if let Some(family) = Self::family(id) {
            if id.starts_with("claude-") {
                id.strip_prefix(&format!("claude-{family}-"))
                    .unwrap()
                    .split('-')
                    .filter(|part| part.len() < 8)
                    .collect::<Vec<_>>()
                    .join(".")
            } else {
                id.strip_prefix("gpt-")
                    .unwrap()
                    .split('-')
                    .next()
                    .unwrap()
                    .to_owned()
            }
        } else {
            String::new()
        };
        version
            .split('.')
            .filter_map(|part| part.parse().ok())
            .collect()
    }
    pub(crate) fn resolve(&self, target: &str) -> Result<String, LlmError> {
        let names = self.0.read().expect("latest models lock");
        let Some(names) = names.as_ref() else {
            return Ok(target.into());
        };
        if names.contains(target) {
            return Ok(target.into());
        }
        let family = Self::family(target);
        if family.is_some() {
            let matches = names
                .iter()
                .filter(|id| Self::family(id) == family)
                .collect::<Vec<_>>();
            if matches.len() == 1 {
                return Ok(matches[0].clone());
            }
        }
        Err(LlmError::Unavailable(format!("No current eligible model is available for policy target {target}. Refresh models in Settings.")))
    }
    pub(crate) fn require_complete(&self, policy: &[&str]) -> Result<(), LlmError> {
        for id in policy {
            self.resolve(id)?;
        }
        Ok(())
    }
    pub(crate) fn capabilities(
        &self,
        mut capabilities: RoutedProviderCapabilities,
    ) -> RoutedProviderCapabilities {
        let count = capabilities.models.len();
        capabilities.models = capabilities
            .models
            .into_iter()
            .filter_map(|mut m| {
                let target = self.resolve(&m.model).ok()?;
                // New versions do not inherit unverified reasoning parameters.
                if target != m.model {
                    m.efforts.clear();
                }
                m.model = target;
                Some(m)
            })
            .collect();
        capabilities.automatic &=
            !capabilities.models.is_empty() && capabilities.models.len() == count;
        capabilities
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::RoutedModelCapability;
    use serde_json::json;
    // CONFORMANCE: REQ-PAP-354 / UT-PAP-651
    // COUNTEREXAMPLE: newest Luna/Sol versions retire OpenAI Auto instead of
    // replacing only the same policy-family targets with conservative efforts.
    #[test]
    fn ut_pap_651_auto_successors() {
        let latest = LatestModels::default();
        latest.set(&BTreeSet::from([
            "gpt-6-luna".into(),
            "gpt-5.6-terra".into(),
            "gpt-6.1-sol".into(),
            "gpt-6-astra".into(),
        ]));
        let caps = RoutedProviderCapabilities {
            automatic: true,
            models: vec![
                RoutedModelCapability {
                    mode: "luna".into(),
                    model: "gpt-5.6-luna".into(),
                    efforts: vec!["low".into()],
                },
                RoutedModelCapability {
                    mode: "terra".into(),
                    model: "gpt-5.6-terra".into(),
                    efforts: vec!["medium".into()],
                },
                RoutedModelCapability {
                    mode: "sol".into(),
                    model: "gpt-5.6-sol".into(),
                    efforts: vec!["high".into()],
                },
                RoutedModelCapability {
                    mode: "astra".into(),
                    model: "gpt-6-astra".into(),
                    efforts: vec!["high".into()],
                },
            ],
        };
        assert_eq!(
            serde_json::to_value(latest.capabilities(caps)).unwrap(),
            json!({"automatic":true,"models":[
                {"mode":"luna","model":"gpt-6-luna","efforts":[]},
                {"mode":"terra","model":"gpt-5.6-terra","efforts":["medium"]},
                {"mode":"sol","model":"gpt-6.1-sol","efforts":[]},
                {"mode":"astra","model":"gpt-6-astra","efforts":["high"]}
            ]})
        );
    }
    // CONFORMANCE: REQ-PAP-354 / UT-PAP-651
    // COUNTEREXAMPLE: a retired policy target remains offered or can execute,
    // or filtering changes a retained model's mode/efforts rather than its eligibility.
    #[test]
    fn ut_pap_651_latest_auto_constraint() {
        let latest = LatestModels::default();
        let caps = RoutedProviderCapabilities {
            automatic: true,
            models: vec![
                RoutedModelCapability {
                    mode: "fast".into(),
                    model: "new".into(),
                    efforts: vec!["low".into()],
                },
                RoutedModelCapability {
                    mode: "old".into(),
                    model: "old".into(),
                    efforts: vec!["high".into()],
                },
            ],
        };
        assert_eq!(
            serde_json::to_value(latest.capabilities(caps.clone())).unwrap(),
            serde_json::to_value(&caps).unwrap()
        );
        assert!(latest.require_complete(&["new", "old"]).is_ok());
        latest.set(&BTreeSet::from(["new".into()]));
        assert_eq!(
            serde_json::to_value(latest.capabilities(caps.clone())).unwrap(),
            json!({"automatic":false,"models":[{"mode":"fast","model":"new","efforts":["low"]}]})
        );
        assert!(latest
            .require_complete(&["new", "old"])
            .unwrap_err()
            .to_string()
            .contains("No current eligible"));
        assert!(latest.require_complete(&["new"]).is_ok());
        latest.set(&BTreeSet::from(["new".into(), "old".into()]));
        assert_eq!(
            serde_json::to_value(latest.capabilities(caps.clone())).unwrap(),
            serde_json::to_value(caps).unwrap()
        );
        latest.set(&BTreeSet::new());
        assert!(latest.require_complete(&["new"]).is_err());
    }
}
