use core::{marker::PhantomData, pin::Pin};
extern crate alloc;
use alloc::{string::ToString, sync::Arc};

use tracelogging::*;
use tracelogging_dynamic::EventBuilder;

use crate::{
    error::EtwError,
    layer::common::SpanStrings,
    native::{CommonSchemaOutput, NormalOutput, OutputMode, time},
    statics::{GLOBAL_ACTIVITY_SEED, activity_id_from_seed, non_empty_activity_id},
    values::{event_values::*, *},
};

// Items within this .rdata section will be sorted alphabetically, thus the start is named with "0", the end "9", and each metadata "5".
// Distinct non-zero sentry values prevent identical-COMDAT folding from merging the boundaries.
#[cfg(not(miri))]
#[allow(non_upper_case_globals)]
#[unsafe(link_section = ".rdata$zRSETW0")]
#[used]
pub(crate) static _start__etw_kw: crate::_details::EventMetadataPtr =
    crate::_details::EventMetadataPtr(core::ptr::without_provenance(1));
#[cfg(not(miri))]
#[allow(non_upper_case_globals)]
#[unsafe(link_section = ".rdata$zRSETW9")]
#[used]
pub(crate) static _stop__etw_kw: crate::_details::EventMetadataPtr =
    crate::_details::EventMetadataPtr(core::ptr::without_provenance(2));

/// The ID of a provider group passed to
/// [`LayerBuilder::with_provider_group`](crate::LayerBuilder::with_provider_group).
///
/// This type is platform-specific. It maps to [`tracelogging::Guid`] on Windows
/// and [`Cow<'static, str>`](alloc::borrow::Cow) on Linux.
pub type ProviderGroupId = crate::native::native_guid;

struct Win32SystemTime {
    st: [u16; 8],
}

impl From<time::Timestamp> for Win32SystemTime {
    fn from(timestamp: time::Timestamp) -> Self {
        let value = time::CivilTime::from(timestamp);
        Win32SystemTime {
            st: [
                value.year as u16,
                value.month as u16,
                0,
                value.day as u16,
                value.hour as u16,
                value.minute as u16,
                value.second as u16,
                (value.nanosecond / 1_000_000) as u16,
            ],
        }
    }
}

#[inline]
fn activity_guid(id: &[u8; 16]) -> Option<tracelogging_dynamic::Guid> {
    non_empty_activity_id(id).map(tracelogging_dynamic::Guid::from_bytes_le)
}

impl AddFieldAndValue for &'_ mut tracelogging_dynamic::EventBuilder {
    fn add_field_value(&mut self, fv: &FieldAndValue) {
        match fv.value {
            ValueTypes::None => (),
            ValueTypes::v_u64(u) => {
                self.add_u64(fv.field_name, *u, OutType::Default, 0);
            }
            ValueTypes::v_i64(i) => {
                self.add_i64(fv.field_name, *i, OutType::Default, 0);
            }
            ValueTypes::v_u128(u) => {
                self.add_binary(fv.field_name, u.to_le_bytes(), OutType::Default, 0);
            }
            ValueTypes::v_i128(i) => {
                self.add_binary(fv.field_name, i.to_le_bytes(), OutType::Default, 0);
            }
            ValueTypes::v_f64(f) => {
                self.add_f64(fv.field_name, *f, OutType::Default, 0);
            }
            ValueTypes::v_bool(b) => {
                self.add_bool32(fv.field_name, *b as i32, OutType::Default, 0);
            }
            ValueTypes::v_str(s) => {
                self.add_str_value(fv.field_name, s.as_ref());
            }
            ValueTypes::v_char(c) => {
                // Or add_str16 with a 1-char (BMP) or 2-char (surrogate-pair) string.
                self.add_u16(fv.field_name, *c as u16, OutType::String, 0);
            }
        }
    }

    fn add_str_value(&mut self, field_name: &'static str, value: &str) {
        self.add_str8(field_name, value, OutType::Utf8, 0);
    }
}

fn callback_fn(
    _source_id: &Guid,
    _event_control_code: u32,
    _level: Level,
    _match_any_keyword: u64,
    _match_all_keyword: u64,
    _filter_data: usize,
    _callback_context: usize,
) {
    // Every time the enablement changes, reset the event-enabled cache
    tracing::callsite::rebuild_interest_cache();
}

#[doc(hidden)]
pub struct Provider<Mode: OutputMode> {
    provider: tracelogging_dynamic::Provider,
    _mode: PhantomData<Mode>,
}

impl<Mode: OutputMode> crate::native::ProviderTraits for Provider<Mode> {
    #[inline(always)]
    fn supports_enable_callback() -> bool {
        true
    }

    fn is_valid_provider(provider_name: &str) -> Result<(), EtwError> {
        if provider_name.is_empty() || provider_name.contains('\0') {
            Err(EtwError::InvalidProviderNameCharacters(
                provider_name.to_string(),
            ))
        } else if provider_name.len() >= 32768 {
            Err(EtwError::TooManyCharacters(provider_name.len()))
        } else {
            Ok(())
        }
    }

    fn is_valid_group(_provider_name: &str, value: &ProviderGroupId) -> Result<(), EtwError> {
        if value == &crate::native::native_guid::zero() {
            Err(EtwError::EmptyProviderGroupGuid)
        } else {
            Ok(())
        }
    }

    #[inline]
    fn enabled(&self, level: &tracing_core::Level, keyword: u64) -> bool {
        self.provider.enabled(Self::map_level(level), keyword)
    }

    fn new<G>(
        provider_name: &str,
        provider_id: &G,
        provider_group: &Option<ProviderGroupId>,
        _default_keyword: u64,
    ) -> Pin<Arc<Self>>
    where
        for<'a> &'a G: Into<crate::native::GuidWrapper>,
    {
        let mut options = tracelogging_dynamic::Provider::options();
        if let Some(guid) = provider_group {
            options.group_id(guid);
        }

        options.callback(callback_fn, 0);

        let wrapper = Arc::pin(Self {
            provider: tracelogging_dynamic::Provider::new_with_id(
                provider_name,
                &options,
                &provider_id.into().into(),
            ),
            _mode: PhantomData,
        });
        unsafe {
            wrapper.as_ref().get_provider().register();
        }

        wrapper
    }
}

impl<Mode: OutputMode> Provider<Mode> {
    #[inline(always)]
    fn get_provider(self: Pin<&Self>) -> Pin<&tracelogging_dynamic::Provider> {
        unsafe { self.map_unchecked(|s| &s.provider) }
    }

    #[inline]
    const fn map_level(level: &tracing_core::Level) -> tracelogging::Level {
        match *level {
            tracing_core::Level::ERROR => tracelogging::Level::Error,
            tracing_core::Level::WARN => tracelogging::Level::Warning,
            tracing_core::Level::INFO => tracelogging::Level::Informational,
            tracing_core::Level::DEBUG => tracelogging::Level::Verbose,
            tracing_core::Level::TRACE => {
                tracelogging::Level::from_int(tracelogging::Level::Verbose.as_int() + 1)
            }
        }
    }
}

impl<Mode: OutputMode> super::EventWriter<NormalOutput> for Provider<Mode> {
    super::delegate_event_writer!(NormalOutput, true);

    fn span_start_in_context(
        self: Pin<&Self>,
        data: crate::layer::common::SpanRef,
        keyword: u64,
        event_tag: u32,
        context: &super::EventContext,
    ) {
        context.with_builder(|eb| {
            eb.reset(
                data.name(),
                Self::map_level(&data.level()),
                keyword,
                event_tag,
            );
            eb.opcode(Opcode::Start);

            eb.add_systemtime(
                "start time",
                &Into::<Win32SystemTime>::into(data.timestamp()).st,
                OutType::DateTimeUtc,
                0,
            );

            for f in data.fields() {
                <&mut EventBuilder as AddFieldAndValue>::add_field_value(
                    &mut &mut *eb,
                    &FieldAndValue {
                        field_name: f.field,
                        value: &f.value,
                    },
                );
            }

            let act = activity_guid(data.activity_id());
            let related = activity_guid(data.related_activity_id());
            let _ = eb.write(&self.get_provider(), act.as_ref(), related.as_ref());
        });
    }

    fn span_stop_in_context(
        self: Pin<&Self>,
        start_stop_times: (time::Timestamp, time::Timestamp),
        data: crate::layer::common::SpanRef,
        keyword: u64,
        event_tag: u32,
        context: &super::EventContext,
    ) {
        context.with_builder(|eb| {
            eb.reset(
                data.name(),
                Self::map_level(&data.level()),
                keyword,
                event_tag,
            );
            eb.opcode(Opcode::Stop);

            eb.add_systemtime(
                "stop time",
                &Into::<Win32SystemTime>::into(start_stop_times.1).st,
                OutType::DateTimeUtc,
                0,
            );

            for f in data.fields() {
                <&mut EventBuilder as AddFieldAndValue>::add_field_value(
                    &mut &mut *eb,
                    &FieldAndValue {
                        field_name: f.field,
                        value: &f.value,
                    },
                );
            }

            let act = activity_guid(data.activity_id());
            let related = activity_guid(data.related_activity_id());
            let _ = eb.write(&self.get_provider(), act.as_ref(), related.as_ref());
        });
    }

    fn write_record_in_context(
        self: Pin<&Self>,
        timestamp: time::Timestamp,
        current_span: u64,
        parent_span: u64,
        event_name: &str,
        level: &tracing_core::Level,
        keyword: u64,
        event_tag: u32,
        event: &tracing::Event<'_>,
        _span_strings: Option<SpanStrings>,
        context: &super::EventContext,
    ) {
        let activity_seed = *GLOBAL_ACTIVITY_SEED;
        let activity_id = activity_id_from_seed(activity_seed, current_span);
        let related_activity_id = activity_id_from_seed(activity_seed, parent_span);

        context.with_builder(|eb| {
            eb.reset(event_name, Self::map_level(level), keyword, event_tag);
            eb.opcode(Opcode::Info);

            eb.add_systemtime(
                "time",
                &Into::<Win32SystemTime>::into(timestamp).st,
                OutType::DateTimeUtc,
                0,
            );

            event.record(&mut EventBuilderVisitorWrapper::from(&mut *eb));

            let act = activity_guid(&activity_id);
            let related = activity_guid(&related_activity_id);
            let _ = eb.write(&self.get_provider(), act.as_ref(), related.as_ref());
        });
    }
}

impl super::common_schema::CommonSchemaBuilder for &'_ mut tracelogging_dynamic::EventBuilder {
    #[inline]
    fn add_csver(&mut self, value: u16) {
        self.add_u16("__csver__", value, OutType::Signed, 0);
    }

    #[inline]
    fn add_struct(&mut self, name: &'static str, field_count: u8) {
        tracelogging_dynamic::EventBuilder::add_struct(self, name, field_count, 0);
    }

    #[inline]
    fn add_utf8_bytes(&mut self, name: &'static str, value: &[u8]) {
        self.add_str8(name, value, OutType::Utf8, 0);
    }
}

impl<Mode: OutputMode> super::EventWriter<CommonSchemaOutput> for Provider<Mode> {
    super::delegate_event_writer!(CommonSchemaOutput, false);

    fn span_start_in_context(
        self: Pin<&Self>,
        _data: crate::layer::common::SpanRef,
        _keyword: u64,
        _event_tag: u32,
        _context: &super::EventContext,
    ) {
    }

    fn span_stop_in_context(
        self: Pin<&Self>,
        start_stop_times: (time::Timestamp, time::Timestamp),
        data: crate::layer::common::SpanRef,
        keyword: u64,
        event_tag: u32,
        context: &super::EventContext,
    ) {
        let level = Self::map_level(&data.level());
        context.with_builder(|eb| {
            eb.reset(data.name(), level, keyword, event_tag);
            eb.opcode(Opcode::Info);
            super::common_schema::write_common_schema_span_stop(
                &mut &mut *eb,
                start_stop_times,
                data,
            );
            let _ = eb.write(&self.get_provider(), None, None);
        });
    }

    fn write_record_in_context(
        self: Pin<&Self>,
        timestamp: time::Timestamp,
        _current_span: u64,
        _parent_span: u64,
        event_name: &str,
        level: &tracing_core::Level,
        keyword: u64,
        event_tag: u32,
        event: &tracing::Event<'_>,
        span_strings: Option<SpanStrings>,
        context: &super::EventContext,
    ) {
        // Format once; PartA time and PartB eventTime are the same instant.
        let event_time = time::to_rfc3339(timestamp.into());
        let level = Self::map_level(level);
        context.with_builder(|eb| {
            eb.reset(event_name, level, keyword, event_tag);
            eb.opcode(Opcode::Info);
            super::common_schema::write_common_schema_record(
                &mut &mut *eb,
                event_time.as_str(),
                event_name,
                event,
                span_strings,
            );
            let _ = eb.write(&self.get_provider(), None, None);
        });
    }
}
