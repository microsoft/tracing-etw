extern crate alloc;
use alloc::string::String;

use thiserror::Error;

#[derive(Error, Debug)]
pub enum EtwError {
    #[error("Provider group GUID must not be zeros")]
    EmptyProviderGroupGuid,
    #[error("Provider group names must be non-empty lower case ASCII or numeric digits: {0:?}")]
    InvalidProviderGroupCharacters(String),
    #[cfg_attr(
        target_os = "linux",
        error("Linux provider names must be non-empty ASCII alphanumeric or '_': {0:?}")
    )]
    #[cfg_attr(
        not(target_os = "linux"),
        error("Provider names must be non-empty and must not contain NUL characters: {0:?}")
    )]
    InvalidProviderNameCharacters(String),
    #[cfg_attr(
        target_os = "linux",
        error(
            "Linux provider name and provider group must be less than 234 characters combined. Current length: {0:?}"
        )
    )]
    #[cfg_attr(
        not(target_os = "linux"),
        error("Provider name must be less than 32768 characters. Current length: {0:?}")
    )]
    TooManyCharacters(usize),
}
