use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// A request method: its wire name, its params (`p`), and its result (`ok`).
pub trait Method {
    const NAME: &'static str;
    type Params: Serialize + DeserializeOwned;
    type Output: Serialize + DeserializeOwned;
}

/// Params or a result with no fields. Encodes as `{}` and accepts `{}` or
/// `null`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Empty {}

impl<'de> Deserialize<'de> for Empty {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Option::<serde::de::IgnoredAny>::deserialize(deserializer)?;
        Ok(Empty {})
    }
}
