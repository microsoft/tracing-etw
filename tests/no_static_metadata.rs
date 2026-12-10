use tracing_etw::LayerBuilder;
use tracing_subscriber::prelude::*;

#[cfg(target_os = "windows")]
#[used]
#[unsafe(link_section = ".rdata$zRSETW_v1_5")]
static NULL_METADATA_1: tracing_etw::_details::EventMetadataPtr =
    tracing_etw::_details::EventMetadataPtr::NONE;

#[cfg(target_os = "windows")]
#[used]
#[unsafe(link_section = ".rdata$zRSETW_v1_5")]
static NULL_METADATA_2: tracing_etw::_details::EventMetadataPtr =
    tracing_etw::_details::EventMetadataPtr::NONE;

#[test]
fn tracing_event_without_static_metadata() {
    let layer: tracing_etw::EtwLayer<tracing_subscriber::Registry, tracing_etw::NormalOutput> =
        LayerBuilder::new("NoStaticMetadata")
            .with_default_keyword(1)
            .__build_for_test()
            .unwrap();
    let subscriber = tracing_subscriber::registry().with(layer);

    tracing::subscriber::with_default(subscriber, || tracing::info!("Hello"));
}
