//! The model an implementing agent takes. builds help workflow (PLAN, BRIEF,
//! EXECUTE) states the same tiers in words: the coordinator names the
//! implementation tier's model on each dispatch.

use crate::review::provider::Provider;

/// The tier of the model an agent runs for an item (builds help workflow,
/// PLAN, BRIEF, EXECUTE). The coordinator names it when it takes the item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    /// Implementing: the tier of an agent that builds to a brief.
    Implementation,
    /// Coordinating, planning, reviewing, and the document work that takes
    /// judgment, such as writing a spec or a plan.
    Strongest,
}

impl Tier {
    /// The word `--tier` takes and the store keeps.
    pub fn word(self) -> &'static str {
        match self {
            Tier::Implementation => "implementation",
            Tier::Strongest => "strongest",
        }
    }

    pub fn from_word(word: &str) -> Option<Tier> {
        [Tier::Implementation, Tier::Strongest]
            .into_iter()
            .find(|tier| tier.word() == word)
    }

    /// The model an agent of <provider> runs at this tier.
    pub fn model(self, provider: Provider) -> &'static str {
        match (self, provider) {
            (Tier::Implementation, Provider::Claude) => "claude-sonnet-5-5",
            (Tier::Implementation, Provider::Codex) => "gpt-6.2-sol",
            (Tier::Strongest, Provider::Claude) => "claude-opus-5-5",
            (Tier::Strongest, Provider::Codex) => "gpt-6.2-astra",
        }
    }
}

impl Tier {
    /// The commit trailer of the Claude model an agent started by builds runs
    /// at this tier (`model`).
    pub fn trailer(self) -> &'static str {
        match self {
            Tier::Implementation => "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>",
            Tier::Strongest => "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>",
        }
    }
}
