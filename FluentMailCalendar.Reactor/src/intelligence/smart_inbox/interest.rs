use serde::{Deserialize, Serialize};

use super::{Category, Priority, SmartEmailAnalysis};
use crate::model::{AccountProvider, MailMessage};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Interest {
    #[default]
    Interesting,
    Other,
}

impl Interest {
    pub fn label(self) -> &'static str {
        match self {
            Self::Interesting => "Interesante",
            Self::Other => "No me interesa",
        }
    }
}

pub fn stable_key(provider: AccountProvider, message: &MailMessage) -> Option<String> {
    if provider == AccountProvider::Gmail && !message.remote_id.is_empty() {
        return Some(format!("gmail:{}", message.remote_id));
    }
    crate::services::threading::message_ids(&message.message_id)
        .next()
        .map(|id| format!("rfc:{id}"))
}

pub fn feedback_key(provider: AccountProvider, message: &MailMessage) -> String {
    stable_key(provider, message).unwrap_or_else(|| format!("local:{}", message.id))
}

pub fn protected(analysis: &SmartEmailAnalysis) -> bool {
    analysis.priority >= Priority::High || analysis.requires_reply || analysis.requires_action
}

pub fn automatic(analysis: Option<&SmartEmailAnalysis>, learned: Option<Interest>) -> Interest {
    if analysis.is_some_and(protected) {
        return Interest::Interesting;
    }
    learned.unwrap_or_else(|| {
        if analysis.is_some_and(|item| {
            item.categories.iter().any(|category| {
                matches!(
                    category,
                    Category::Newsletters | Category::Publicidad | Category::Notificaciones
                )
            })
        }) {
            Interest::Other
        } else {
            Interest::Interesting
        }
    })
}

/// Dos vecinos de la misma clase deben superar al mejor ejemplo contrario.
pub fn suggest(vector: &[f32], examples: &[(Interest, &[f32])]) -> Option<Interest> {
    let mut groups = [Vec::new(), Vec::new()];
    for (interest, candidate) in examples {
        if vector.len() != candidate.len() {
            continue;
        }
        let score = vector
            .iter()
            .zip(*candidate)
            .map(|(a, b)| a * b)
            .sum::<f32>();
        if score.is_finite() {
            groups[usize::from(*interest == Interest::Other)].push(score);
        }
    }
    for scores in &mut groups {
        scores.sort_by(|left, right| right.total_cmp(left));
    }
    for (index, interest) in [Interest::Interesting, Interest::Other]
        .into_iter()
        .enumerate()
    {
        if let (Some(second), Some(opposite)) = (groups[index].get(1), groups[1 - index].first())
            && *second >= 0.62
            && second - opposite >= 0.08
        {
            return Some(interest);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_need_repeated_agreement_and_never_hide_protected_mail() {
        let query = [1.0, 0.0];
        let noise = [Interest::Other; 2];
        let examples = [
            (noise[0], &[0.93, 0.37][..]),
            (noise[1], &[0.78, 0.62][..]),
            (Interest::Interesting, &[0.55, 0.83][..]),
        ];
        assert_eq!(suggest(&query, &examples), Some(Interest::Other));
        assert_eq!(suggest(&query, &examples[1..]), None);
        assert_eq!(
            suggest(
                &query,
                &[
                    (Interest::Other, examples[0].1),
                    (Interest::Other, examples[1].1),
                    (Interest::Interesting, &[0.76, 0.65])
                ]
            ),
            None
        );
        let priority = SmartEmailAnalysis {
            priority: Priority::High,
            ..Default::default()
        };
        assert_eq!(
            automatic(Some(&priority), Some(Interest::Other)),
            Interest::Interesting
        );
    }
}
