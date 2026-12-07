use core::marker::PhantomData;
extern crate alloc;
use alloc::{boxed::Box, string::ToString};

#[cfg(feature = "std")]
use tracing::Subscriber;
#[cfg(feature = "std")]
use tracing::metadata::LevelFilter;
#[cfg(feature = "std")]
#[allow(unused_imports)]
use tracing_subscriber::{
    filter::{FilterExt, Filtered, Targets, combinator::And},
    layer::{Filter, Layer},
    registry::LookupSpan,
};

use crate::layer::_EtwTracingSubscriber;

use crate::error::EtwError;
#[cfg(feature = "std")]
use crate::layer::registry_subscriber::EtwFilter;
use crate::native::{
    CommonSchemaOutput, EventWriter, GuidWrapper, NormalOutput, OutputMode, ProviderTraits,
};

/// Builds a tracing layer or standalone [tracing::Subscriber] for a single
/// ETW or user_events provider. Use [LayerBuilder::new] to construct a new
/// builder for the given provider name. Use the `with_*` methods to set
/// additional properties for the provider, such as the keyword to use
/// for events (default: 1) or a specific provider GUID (default: a hash of
/// the provider name).
///
/// Use [LayerBuilder::new_common_schema_events] to create a layer that
/// will log events in the Common Schema 4.0 mapping. Only use this if
/// you know that you need events in this format.
///
/// Multiple `tracing_etw` layers can be created at the same time,
/// with different provider names/IDs, keywords, or output formats.
/// With `std`, [target filters](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/index.html)
/// can then be used to direct specific events to specific layers.
pub struct LayerBuilder<OutMode: OutputMode> {
    provider_name: Box<str>,
    provider_id: GuidWrapper,
    provider_group: Option<crate::native::ProviderGroupId>,
    default_keyword: u64,
    _o: PhantomData<OutMode>,
}

impl LayerBuilder<NormalOutput> {
    /// Creates a new ETW/user_events layer that will log events from a provider
    /// with the given name.
    ///
    /// ```
    /// # let layer =
    /// tracing_etw::LayerBuilder::new("SampleProviderName")
    /// # ;
    /// # let built = layer.build_subscriber();
    /// # assert!(built.is_ok());
    /// ```
    ///
    #[allow(clippy::new_ret_no_self)]
    pub fn new(name: &str) -> LayerBuilder<NormalOutput> {
        LayerBuilder::<NormalOutput> {
            provider_name: name.to_string().into_boxed_str(),
            provider_id: GuidWrapper::from_name(name),
            provider_group: None,
            default_keyword: 1,
            _o: PhantomData,
        }
    }
}

impl LayerBuilder<CommonSchemaOutput> {
    /// For advanced scenarios.
    /// Emit events that follow the Common Schema 4.0 mapping.
    /// Recommended only for compatibility with specialized event consumers.
    /// Most ETW consumers will not benefit from events in this schema, and
    /// may perform worse. Common Schema events are much slower to generate
    /// and should not be enabled unless absolutely necessary.
    ///
    /// ```
    /// # let layer =
    /// tracing_etw::LayerBuilder::new_common_schema_events("SampleProviderName")
    /// # ;
    /// # let built = layer.build_subscriber();
    /// # assert!(built.is_ok());
    /// ```
    ///
    pub fn new_common_schema_events(name: &str) -> LayerBuilder<CommonSchemaOutput> {
        LayerBuilder::<CommonSchemaOutput> {
            provider_name: name.to_string().into_boxed_str(),
            provider_id: GuidWrapper::from_name(name),
            provider_group: None,
            default_keyword: 1,
            _o: PhantomData,
        }
    }
}

impl<OutMode: OutputMode + 'static> LayerBuilder<OutMode> {
    /// For advanced scenarios.
    /// Assign a provider ID to the ETW provider rather than use
    /// one generated from the provider name.
    ///
    /// ```
    /// # let layer =
    /// tracing_etw::LayerBuilder::new("SampleProviderName")
    ///     .with_provider_id(0x2bd01356_123d_45bb_b99b_9d7ec39e4954_u128);
    /// # assert_eq!(layer.get_provider_id().to_u128(), 0x2bd01356_123d_45bb_b99b_9d7ec39e4954_u128);
    /// # let built = layer.build_subscriber();
    /// # assert!(built.is_ok());
    /// ```
    ///
    /// ID can be of any type that converts to [`GuidWrapper`] such as:
    /// * `u128`
    /// * References to platform specific Guid types like `&tracelogging::Guid` (on Windows)
    ///   and `&eventheader::Guid` (on Linux)
    ///
    /// See the `From` trait implementations of [`GuidWrapper`] for available options.
    pub fn with_provider_id(mut self, id: impl Into<GuidWrapper>) -> Self {
        self.provider_id = id.into();
        self
    }

    /// Get the current provider ID that will be used for the ETW provider.
    /// This is a convenience function to help with tools that do not implement
    /// the standard provider name to ID algorithm.
    ///
    /// ```
    /// # let layer = tracing_etw::LayerBuilder::new("SampleProviderName");
    /// let provider_id = layer.get_provider_id();
    /// # println!("Provider GUID: {:032x}", provider_id.to_u128());
    /// # let built = layer.build_subscriber();
    /// # assert!(built.is_ok());
    /// ```
    pub fn get_provider_id(&self) -> GuidWrapper {
        self.provider_id
    }

    /// Set the keyword used for events that do not explicitly set a keyword.
    ///
    /// Events logged with the [crate::etw_event!] macro specify a keyword for the event.
    /// Events and spans logged with the [tracing::event!], [tracing::span!],
    /// or other similar `tracing` macros will use the default keyword.
    ///
    /// If this method is not called, the default keyword will be `1`.
    ///
    /// Keyword value `0` is special in ETW (but not user_events), and should
    /// not be used.
    ///
    /// Keywords in ETW are bitmasks, with the high 16 bits being reserved by Microsoft.
    /// See <https://learn.microsoft.com/en-us/windows/win32/wes/defining-keywords-used-to-classify-types-of-events>
    /// for more information about keywords in ETW.
    ///
    /// Keywords in user_events are not bitmasks.
    ///
    /// ```
    /// # let layer =
    /// tracing_etw::LayerBuilder::new("SampleProviderName")
    ///     .with_default_keyword(0x1000)
    /// # ;
    /// # let built = layer.build_subscriber();
    /// # assert!(built.is_ok());
    /// ```
    ///
    pub fn with_default_keyword(mut self, kw: u64) -> Self {
        self.default_keyword = kw;
        self
    }

    /// For advanced scenarios.
    /// Set the provider group to join this provider to.
    ///
    /// For ETW, the group ID must be a GUID.
    ///
    /// For user_events, the group ID must be a string.
    pub fn with_provider_group(mut self, group_id: impl Into<crate::ProviderGroupId>) -> Self {
        self.provider_group = Some(group_id.into());
        self
    }

    fn validate_config(&self) -> Result<(), EtwError> {
        crate::native::Provider::<OutMode>::is_valid_provider(&self.provider_name).and_then(|_| {
            self.provider_group.as_ref().map_or_else(
                || Ok(()),
                |group| {
                    crate::native::Provider::<OutMode>::is_valid_group(&self.provider_name, group)
                },
            )
        })
    }

    fn new_tracing_subscriber<S>(&self) -> _EtwTracingSubscriber<OutMode, S>
    where
        crate::native::Provider<OutMode>: ProviderTraits,
    {
        _EtwTracingSubscriber {
            provider: crate::native::Provider::<OutMode>::new(
                &self.provider_name,
                &self.provider_id,
                &self.provider_group,
                self.default_keyword,
            ),
            default_keyword: self.default_keyword,
            subscriber_id: crate::layer::core_subscriber::next_id(),
            #[cfg(feature = "opentelemetry")]
            dispatch: Default::default(),
            #[cfg(feature = "std")]
            attached: Default::default(),
            #[cfg(feature = "std")]
            registry_layer: false,
            _p: PhantomData,
        }
    }

    #[cfg(feature = "std")]
    fn new_registry_layer<S>(&self) -> _EtwTracingSubscriber<OutMode, S>
    where
        crate::native::Provider<OutMode>: ProviderTraits,
    {
        let mut layer = self.new_tracing_subscriber();
        layer.registry_layer = true;
        layer
    }

    #[cfg(feature = "std")]
    fn build_target_filter(&self, target: &'static str) -> Targets {
        let mut targets = Targets::new().with_target(&*self.provider_name, LevelFilter::TRACE);

        if !target.is_empty() {
            targets = targets.with_target(target, LevelFilter::TRACE)
        }

        targets
    }

    // The filter is responsible for the enabled checks for the layer
    #[cfg(feature = "std")]
    fn build_filter<S>(&self, layer: _EtwTracingSubscriber<OutMode, S>) -> EtwFilter<S, OutMode>
    where
        S: Subscriber + for<'a> LookupSpan<'a>,
    {
        EtwFilter::<S, OutMode> { layer }
    }

    /// Constructs a [tracing_subscriber::Layer] implementation.
    ///
    /// This layer includes a [tracing_subscriber::layer::Filter] that reports to `tracing` when
    /// an event is enabled to a ETW/user_events collector. Disabled events can then be more
    /// efficiently skipped over.
    ///
    /// ```
    /// # use tracing_subscriber::prelude::*;
    /// # let reg = tracing_subscriber::registry();
    /// let built_layer = tracing_etw::LayerBuilder::new("SampleProviderName").build_layer();
    /// assert!(built_layer.is_ok());
    /// # reg.with(built_layer.unwrap());
    /// ```
    ///
    #[allow(clippy::type_complexity)]
    #[cfg_attr(docsrs, doc(cfg(feature = "std")))]
    #[cfg(feature = "std")]
    pub fn build_layer<S>(
        self,
    ) -> Result<Filtered<_EtwTracingSubscriber<OutMode, S>, EtwFilter<S, OutMode>, S>, EtwError>
    where
        S: Subscriber + for<'a> LookupSpan<'a>,
        crate::native::Provider<OutMode>: ProviderTraits + EventWriter<OutMode>,
    {
        self.validate_config()?;

        let layer = self.new_registry_layer::<S>();

        let filter = self.build_filter(layer.clone());

        Ok(layer.with_filter(filter))
    }

    /// Constructs a [tracing_core::Subscriber] implementation.
    #[cfg_attr(
        feature = "std",
        doc = "Prefer [Self::build_layer] when `tracing_subscriber::Registry` can be used."
    )]
    /// This subscriber manages its own span IDs, per-thread entered-span context,
    /// and reference-counted span lifetime, including retaining parents of live children.
    ///
    /// It checks native provider enablement directly, without per-layer filtering.
    /// This is the only builder available when the crate's `std` feature is disabled,
    /// using `no_std + alloc` with native operating-system services on Windows
    /// and Linux. Other targets retain a standard-library-backed no-op exporter.
    ///
    /// ```
    /// let subscriber = tracing_etw::LayerBuilder::new("SampleProviderName")
    ///     .build_subscriber()
    ///     .unwrap();
    /// tracing::subscriber::set_global_default(subscriber).expect("Set subscriber");
    /// ```
    ///
    #[allow(clippy::type_complexity)]
    pub fn build_subscriber(self) -> Result<_EtwTracingSubscriber<OutMode>, EtwError>
    where
        crate::native::Provider<OutMode>: ProviderTraits + EventWriter<OutMode>,
    {
        self.validate_config()?;

        Ok(self.new_tracing_subscriber())
    }

    /// Constructs a [tracing_subscriber::Layer] implementation, equivalent to [Self::build_layer].
    ///
    /// This layer includes a [tracing_subscriber::layer::Filter] that reports to `tracing` when
    /// an event is enabled to a ETW/user_events collector. Disabled events can then be more
    /// efficiently skipped over.
    ///
    /// This method requires the `std` feature. Use [Self::build_subscriber] to construct
    /// the standalone subscriber in either feature configuration.
    ///
    /// ```
    /// # use tracing_subscriber::prelude::*;
    /// # let reg = tracing_subscriber::registry();
    /// let built_layer = tracing_etw::LayerBuilder::new("SampleProviderName").build();
    /// assert!(built_layer.is_ok());
    /// # reg.with(built_layer.unwrap());
    /// ```
    ///
    #[allow(clippy::type_complexity)]
    #[cfg_attr(docsrs, doc(cfg(feature = "std")))]
    #[cfg(feature = "std")]
    pub fn build<S>(
        self,
    ) -> Result<Filtered<_EtwTracingSubscriber<OutMode, S>, EtwFilter<S, OutMode>, S>, EtwError>
    where
        S: Subscriber + for<'a> LookupSpan<'a>,
        crate::native::Provider<OutMode>: ProviderTraits + EventWriter<OutMode>,
    {
        self.build_layer()
    }

    /// Constructs the configured layer with a target [tracing_subscriber::filter] applied.
    /// This can be used to target specific events to specific layers, and in effect allow
    /// specific events to be logged only from specific ETW/user_event providers.
    ///
    /// ```
    /// # use tracing::event;
    /// # use tracing_subscriber::prelude::*;
    /// # let reg = tracing_subscriber::registry();
    /// let built_layer = tracing_etw::LayerBuilder::new("SampleProviderName")
    ///     .build_with_target("MyTargetName");
    /// assert!(built_layer.is_ok());
    /// # reg.with(built_layer.unwrap());
    ///
    /// // ...
    ///
    /// event!(target: "MyTargetName", tracing::Level::INFO, "My event");
    ///
    /// // When build_with_target is used, the provider name is also always added as a target
    /// event!(target: "SampleProviderName", tracing::Level::INFO, "My event");
    /// ```
    ///
    #[allow(clippy::type_complexity)]
    #[cfg_attr(docsrs, doc(cfg(feature = "std")))]
    #[cfg(feature = "std")]
    pub fn build_with_target<S>(
        self,
        target: &'static str,
    ) -> Result<
        Filtered<_EtwTracingSubscriber<OutMode, S>, And<EtwFilter<S, OutMode>, Targets, S>, S>,
        EtwError,
    >
    where
        S: Subscriber + for<'a> LookupSpan<'a>,
        crate::native::Provider<OutMode>: ProviderTraits + EventWriter<OutMode>,
    {
        self.validate_config()?;

        let layer = self.new_registry_layer::<S>();

        let filter = self.build_filter(layer.clone());

        let targets = self.build_target_filter(target);

        Ok(layer.with_filter(filter.and(targets)))
    }

    // Private. For integration tests only. Builds a layer implementation without a filter.
    // Serves absolutely no purposes outside of making testing easier.
    #[doc(hidden)]
    #[allow(clippy::type_complexity)]
    #[cfg_attr(docsrs, doc(cfg(feature = "std")))]
    #[cfg(feature = "std")]
    pub fn __build_for_test<S>(self) -> Result<_EtwTracingSubscriber<OutMode, S>, EtwError>
    where
        S: Subscriber + for<'a> LookupSpan<'a>,
        crate::native::Provider<OutMode>: ProviderTraits + EventWriter<OutMode>,
    {
        self.validate_config()?;

        // By skipping the adding the filter, we can avoid the enablement checks and
        // ensure the code is actually being run and writing an event, without needing
        // to set up an external listener.
        Ok(self.new_registry_layer())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_nul_and_overlong_provider_names() {
        assert!(matches!(
            LayerBuilder::new("").build_subscriber(),
            Err(EtwError::InvalidProviderNameCharacters(_))
        ));
        assert!(matches!(
            LayerBuilder::new("bad\0name").build_subscriber(),
            Err(EtwError::InvalidProviderNameCharacters(_))
        ));

        #[cfg(target_os = "linux")]
        {
            let max_ok = "a".repeat(233);
            assert!(LayerBuilder::new(&max_ok).build_subscriber().is_ok());

            let too_long = "a".repeat(234);
            assert!(matches!(
                LayerBuilder::new(&too_long).build_subscriber(),
                Err(EtwError::TooManyCharacters(234))
            ));

            assert!(matches!(
                LayerBuilder::new("ValidProvider")
                    .with_provider_group("")
                    .build_subscriber(),
                Err(EtwError::InvalidProviderGroupCharacters(_))
            ));
            assert!(matches!(
                LayerBuilder::new("ValidProvider")
                    .with_provider_group("BadUpper")
                    .build_subscriber(),
                Err(EtwError::InvalidProviderGroupCharacters(_))
            ));

            let group_ok = "a".repeat(230);
            assert!(
                LayerBuilder::new(&group_ok)
                    .with_provider_group("abc")
                    .build_subscriber()
                    .is_ok()
            );
            assert!(matches!(
                LayerBuilder::new(&group_ok)
                    .with_provider_group("abcd")
                    .build_subscriber(),
                Err(EtwError::TooManyCharacters(234))
            ));
        }

        #[cfg(not(target_os = "linux"))]
        {
            let max_ok = "a".repeat(32767);
            let too_long = "a".repeat(32768);
            if cfg!(miri) {
                assert!(
                    crate::native::Provider::<NormalOutput>::is_valid_provider(&max_ok).is_ok()
                );
                assert!(matches!(
                    crate::native::Provider::<NormalOutput>::is_valid_provider(&too_long),
                    Err(EtwError::TooManyCharacters(32768))
                ));
            } else {
                assert!(LayerBuilder::new(&max_ok).build_subscriber().is_ok());
                assert!(matches!(
                    LayerBuilder::new(&too_long).build_subscriber(),
                    Err(EtwError::TooManyCharacters(32768))
                ));
            }
        }

        #[cfg(target_os = "windows")]
        {
            assert!(matches!(
                LayerBuilder::new("ValidProvider")
                    .with_provider_group(crate::ProviderGroupId::zero())
                    .build_subscriber(),
                Err(EtwError::EmptyProviderGroupGuid)
            ));
        }
    }
}
