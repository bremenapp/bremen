use serde::{Deserialize, Serialize};

/// Display choices chosen by Lead in the same response as its question.
/// A selected label is an ordinary user reply, never execution authorization.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
    #[serde(default)]
    pub recommended: bool,
}

pub(super) fn deserialize_options<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<QuestionOption>, D::Error> {
    use serde::de::Error;
    let mut options = Vec::<QuestionOption>::deserialize(deserializer)?;
    if !options.is_empty() && !(2..=4).contains(&options.len()) {
        return Err(D::Error::custom("a question needs 2–4 options or none"));
    }
    for (index, option) in options.iter().enumerate() {
        // Selection sends this label through the existing message transport.
        if option.label.len() > crate::messages::MESSAGE_LIMIT {
            return Err(D::Error::custom(
                "option label exceeds the reply message limit",
            ));
        }
        if [&option.label, &option.description]
            .iter()
            .any(|text| text.trim().is_empty() || text.chars().any(char::is_control))
        {
            return Err(D::Error::custom(
                "option text must be nonempty and on one line",
            ));
        }
        if options[..index]
            .iter()
            .any(|other| other.label.trim() == option.label.trim())
        {
            return Err(D::Error::custom("question option labels must be distinct"));
        }
    }
    if options.iter().filter(|o| o.recommended).count() > 1 {
        return Err(D::Error::custom(
            "a question can recommend at most one option",
        ));
    }
    // Keep the model's recommendation and the relative order of other options.
    if let Some(index) = options.iter().position(|o| o.recommended) {
        options[..=index].rotate_right(1);
    }
    Ok(options)
}
