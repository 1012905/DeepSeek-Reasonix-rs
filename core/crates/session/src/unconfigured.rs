//! The provider a runtime holds while the host resolved no source (Go
//! `internal/model/noprovider`): the runtime opens like any other and the
//! first turn is refused with a typed identity instead of the open failing.

use std::pin::Pin;

use reasonix_provider::{ChatCompletionRequest, Provider, ProviderError, ProviderStream};

/// The placeholder's provider name (Go `config.UnconfiguredName`).
pub const UNCONFIGURED_PROVIDER: &str = "unconfigured";

/// The identity a refused turn carries: [`crate::turns::SubmitRefusal::NoProviderConfigured`]
/// in process, this code on the event wire.
pub const NO_PROVIDER_CODE: &str = "provider.none_configured";

/// A provider that answers every request with a typed refusal. The turn
/// boundary refuses before a request is built; this is the backstop for any
/// path that reaches the port directly.
#[derive(Debug, Default)]
pub struct UnconfiguredProvider;

impl Provider for UnconfiguredProvider {
    fn name(&self) -> &str {
        UNCONFIGURED_PROVIDER
    }

    fn stream<'a>(
        &'a self,
        _req: &'a ChatCompletionRequest,
    ) -> Pin<
        Box<
            dyn std::future::Future<Output = Result<Box<dyn ProviderStream>, ProviderError>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async {
            Err(ProviderError::Config {
                message: NO_PROVIDER_CODE.to_owned(),
            })
        })
    }
}
