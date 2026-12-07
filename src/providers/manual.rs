//! Manual channel validation for devices without working ISAPI discovery.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ManualProviderError {
    #[error("channel_id must not be empty")]
    EmptyChannelId,

    #[error("camera name must not be empty")]
    EmptyName,

    #[error("stream_id must not be empty when specified")]
    EmptyStreamId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualChannelSpec {
    pub channel_id: String,
    pub name: String,
    pub main_stream_id: Option<String>,
    pub sub_stream_id: Option<String>,
}

impl ManualChannelSpec {
    /// Validates and normalizes a manual channel entry.
    pub fn validate(
        channel_id: &str,
        name: &str,
        main_stream_id: Option<&str>,
        sub_stream_id: Option<&str>,
    ) -> Result<Self, ManualProviderError> {
        let channel_id = channel_id.trim().to_string();
        if channel_id.is_empty() {
            return Err(ManualProviderError::EmptyChannelId);
        }

        let name = name.trim().to_string();
        if name.is_empty() {
            return Err(ManualProviderError::EmptyName);
        }

        let main_stream_id = normalize_optional_stream_id(main_stream_id)?;
        let sub_stream_id = normalize_optional_stream_id(sub_stream_id)?;

        Ok(Self {
            channel_id,
            name,
            main_stream_id,
            sub_stream_id,
        })
    }
}

fn normalize_optional_stream_id(raw: Option<&str>) -> Result<Option<String>, ManualProviderError> {
    match raw {
        None => Ok(None),
        Some(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Err(ManualProviderError::EmptyStreamId)
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_manual_channel_fields() {
        let spec = ManualChannelSpec::validate(" 1 ", " Gate Cam ", Some("101"), Some("102"))
            .expect("valid manual spec");
        assert_eq!(spec.channel_id, "1");
        assert_eq!(spec.name, "Gate Cam");
        assert_eq!(spec.main_stream_id.as_deref(), Some("101"));
        assert_eq!(spec.sub_stream_id.as_deref(), Some("102"));

        assert!(matches!(
            ManualChannelSpec::validate("   ", "Cam", None, None),
            Err(ManualProviderError::EmptyChannelId)
        ));
        assert!(matches!(
            ManualChannelSpec::validate("1", "   ", None, None),
            Err(ManualProviderError::EmptyName)
        ));
    }
}
