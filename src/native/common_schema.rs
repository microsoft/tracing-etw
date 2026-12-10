use crate::{
    layer::common::{SpanRef, SpanStrings},
    native::time,
    values::{
        FieldAndValue, ValueTypes,
        event_values::{
            AddFieldAndValue, CommonSchemaPartCBuilder, EventBuilderVisitorWrapper,
            MAX_STRUCT_FIELDS, count_event_fields,
        },
    },
};

pub(crate) trait CommonSchemaBuilder: AddFieldAndValue {
    const SUPPORTS_BOOKMARK: bool = false;

    fn add_csver(&mut self, value: u16);
    fn add_struct(&mut self, name: &'static str, field_count: u8);
    fn add_struct_with_bookmark(
        &mut self,
        name: &'static str,
        initial_field_count: u8,
        bookmark: &mut usize,
    ) {
        let _ = bookmark;
        self.add_struct(name, initial_field_count);
    }
    fn set_struct_field_count(&mut self, _bookmark: usize, _field_count: u8) {}
    fn add_utf8_bytes(&mut self, name: &'static str, value: &[u8]);
}

// Single-pass PartC builder for backends that support patching struct field counts via bookmark.
struct BookmarkedPartCBuilder<'a, B: CommonSchemaBuilder> {
    eb: &'a mut B,
    bookmark: usize,
    count: u8,
}

impl<'a, B: CommonSchemaBuilder> BookmarkedPartCBuilder<'a, B> {
    #[inline]
    fn new(eb: &'a mut B) -> Self {
        Self {
            eb,
            bookmark: 0,
            count: 0,
        }
    }

    #[inline]
    fn open_or_increment(&mut self) -> bool {
        if self.count >= MAX_STRUCT_FIELDS {
            return false;
        }
        if self.count == 0 {
            self.eb
                .add_struct_with_bookmark("PartC", 1, &mut self.bookmark);
        }
        self.count += 1;
        true
    }

    #[inline]
    fn finish(self) {
        if self.count > 1 {
            self.eb.set_struct_field_count(self.bookmark, self.count);
        }
    }
}

impl<B: CommonSchemaBuilder> AddFieldAndValue for BookmarkedPartCBuilder<'_, B> {
    #[inline(always)]
    fn can_add_field(&self) -> bool {
        self.count < MAX_STRUCT_FIELDS
    }

    fn add_field_value(&mut self, fv: &FieldAndValue) {
        if matches!(fv.value, ValueTypes::None) || !self.open_or_increment() {
            return;
        }

        let field_name = if fv.field_name == "message" && matches!(fv.value, ValueTypes::v_str(_)) {
            "Body"
        } else {
            fv.field_name
        };

        self.eb.add_field_value(&FieldAndValue {
            field_name,
            value: fv.value,
        });
    }

    fn add_str_value(&mut self, field_name: &'static str, value: &str) {
        if !self.open_or_increment() {
            return;
        }

        let field_name = if field_name == "message" {
            "Body"
        } else {
            field_name
        };
        self.eb.add_str_value(field_name, value);
    }
}

pub(crate) fn write_common_schema_span_stop<B: CommonSchemaBuilder>(
    eb: &mut B,
    start_stop_times: (time::Timestamp, time::Timestamp),
    data: &SpanRef<'_>,
) {
    let span_strings = data.span_strings();
    eb.add_csver(0x0401);
    eb.add_struct("PartA", 2);
    {
        let stop_time = time::to_rfc3339(start_stop_times.1.into());
        eb.add_utf8_bytes("time", stop_time.as_str().as_bytes());

        let trace_id = span_strings.trace_id();
        eb.add_struct("ext_dt", if trace_id.is_some() { 2 } else { 1 });
        {
            if let Some(trace_id) = trace_id {
                eb.add_utf8_bytes("traceId", trace_id);
            }
            eb.add_utf8_bytes("spanId", &span_strings.span_id);
        }
    }

    let partb_field_count = 3 + if span_strings.parent_span_id().is_some() {
        1
    } else {
        0
    };

    eb.add_struct("PartB", partb_field_count);
    {
        eb.add_utf8_bytes("_typeName", b"Span");

        if let Some(pid) = span_strings.parent_span_id() {
            eb.add_utf8_bytes("parentId", pid);
        }

        eb.add_utf8_bytes("name", data.name().as_bytes());

        let start_time = time::to_rfc3339(start_stop_times.0.into());
        eb.add_utf8_bytes("startTime", start_time.as_str().as_bytes());
    }

    if B::SUPPORTS_BOOKMARK {
        let mut pfv = BookmarkedPartCBuilder::new(eb);
        for f in data.fields() {
            pfv.add_field_value(&FieldAndValue {
                field_name: f.field,
                value: &f.value,
            });
        }
        pfv.finish();
    } else {
        let partc_field_count = data.present_field_count(MAX_STRUCT_FIELDS);
        if partc_field_count > 0 {
            eb.add_struct("PartC", partc_field_count);
            let mut pfv = CommonSchemaPartCBuilder::new(eb, partc_field_count);
            for f in data.fields() {
                pfv.add_field_value(&FieldAndValue {
                    field_name: f.field,
                    value: &f.value,
                });
            }
            debug_assert_eq!(pfv.remaining(), 0);
        }
    }
}

pub(crate) fn write_common_schema_record<B: CommonSchemaBuilder>(
    eb: &mut B,
    event_time: &str,
    event_name: &str,
    event: &tracing::Event<'_>,
    span_strings: Option<SpanStrings>,
) {
    eb.add_csver(0x0401);
    eb.add_struct("PartA", 1 + if span_strings.is_some() { 1 } else { 0 });
    {
        eb.add_utf8_bytes("time", event_time.as_bytes());

        if let Some(span_strings) = span_strings {
            let trace_id = span_strings.trace_id();
            eb.add_struct("ext_dt", if trace_id.is_some() { 2 } else { 1 });
            {
                if let Some(trace_id) = trace_id {
                    eb.add_utf8_bytes("traceId", trace_id);
                }
                eb.add_utf8_bytes("spanId", &span_strings.span_id);
            }
        }
    }

    eb.add_struct("PartB", 3);
    {
        eb.add_utf8_bytes("_typeName", b"Log");
        eb.add_utf8_bytes("name", event_name.as_bytes());
        eb.add_utf8_bytes("eventTime", event_time.as_bytes());
    }

    if B::SUPPORTS_BOOKMARK {
        if !event.metadata().fields().is_empty() {
            let mut visitor = EventBuilderVisitorWrapper::from(BookmarkedPartCBuilder::new(eb));
            event.record(&mut visitor);
            visitor.wrapped.finish();
        }
    } else {
        let partc_field_count = count_event_fields(event);
        if partc_field_count > 0 {
            eb.add_struct("PartC", partc_field_count);
            let mut visitor = CommonSchemaPartCBuilder::make_visitor(eb, partc_field_count);
            event.record(&mut visitor);
            debug_assert_eq!(visitor.wrapped.remaining(), 0);
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate alloc;
    use super::*;
    use crate::{
        native::{CommonSchemaOutput, EventWriter},
        values::ValueTypes,
    };
    use alloc::{
        string::{String, ToString},
        vec::Vec,
    };
    use tracing::callsite::Callsite;

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn schema_version_has_unsigned_16_bit_wire_encoding() {
        use crate::native::LocalEventBuilder;

        let mut actual = LocalEventBuilder::new();
        (&mut actual).add_csver(0x0401);
        let mut expected = LocalEventBuilder::new();
        #[cfg(windows)]
        expected.add_u16("__csver__", 0x0401, tracelogging::OutType::Default, 0);
        #[cfg(target_os = "linux")]
        expected.add_value(
            "__csver__",
            0x0401_u16,
            eventheader::FieldFormat::Default,
            0,
        );

        // Debug exposes the native metadata and payload buffers without a collector.
        assert_eq!(alloc::format!("{actual:?}"), alloc::format!("{expected:?}"));
    }

    #[derive(Debug, PartialEq)]
    enum Entry {
        CsVer(u16),
        Struct(&'static str, u8),
        Utf8(&'static str, String),
        Scalar(&'static str, i64),
    }

    #[derive(Default)]
    struct RecordedCommonSchema<const BOOKMARK: bool = false>(Vec<Entry>);

    impl<const BOOKMARK: bool> AddFieldAndValue for RecordedCommonSchema<BOOKMARK> {
        fn add_field_value(&mut self, fv: &FieldAndValue) {
            match fv.value {
                ValueTypes::None => {}
                ValueTypes::v_str(s) => self.add_str_value(fv.field_name, s.as_ref()),
                ValueTypes::v_i64(v) => self.0.push(Entry::Scalar(fv.field_name, *v)),
                ValueTypes::v_u64(v) => self.0.push(Entry::Scalar(fv.field_name, *v as i64)),
                ValueTypes::v_bool(v) => self.0.push(Entry::Scalar(fv.field_name, *v as i64)),
                _ => self.0.push(Entry::Scalar(fv.field_name, 0)),
            }
        }

        fn add_str_value(&mut self, field_name: &'static str, value: &str) {
            self.0.push(Entry::Utf8(field_name, value.to_string()));
        }
    }

    impl<const BOOKMARK: bool> CommonSchemaBuilder for RecordedCommonSchema<BOOKMARK> {
        const SUPPORTS_BOOKMARK: bool = BOOKMARK;

        fn add_csver(&mut self, value: u16) {
            self.0.push(Entry::CsVer(value));
        }

        fn add_struct(&mut self, name: &'static str, field_count: u8) {
            assert!(
                (1..=127).contains(&field_count),
                "Common Schema struct {name} has invalid field count {field_count}"
            );
            self.0.push(Entry::Struct(name, field_count));
        }

        fn add_struct_with_bookmark(
            &mut self,
            name: &'static str,
            initial_field_count: u8,
            bookmark: &mut usize,
        ) {
            assert!(BOOKMARK);
            *bookmark = self.0.len();
            self.add_struct(name, initial_field_count);
        }

        fn set_struct_field_count(&mut self, bookmark: usize, field_count: u8) {
            assert!(BOOKMARK);
            assert!((1..=127).contains(&field_count));
            match &mut self.0[bookmark] {
                Entry::Struct(_, count) => *count = field_count,
                other => panic!("Expected Struct at bookmark, got {other:?}"),
            }
        }

        fn add_utf8_bytes(&mut self, name: &'static str, value: &[u8]) {
            assert!(
                !value.contains(&0),
                "Common Schema string field {name} must not contain NUL bytes"
            );
            self.0.push(Entry::Utf8(
                name,
                core::str::from_utf8(value).unwrap().to_string(),
            ));
        }
    }

    // Verifies every Struct(name, count) is followed by exactly `count` direct children.
    fn assert_valid_struct_counts(entries: &[Entry]) {
        fn consume_one(entries: &[Entry], idx: &mut usize) {
            assert!(*idx < entries.len(), "Missing child field in struct");
            let current = &entries[*idx];
            *idx += 1;
            if let Entry::Struct(_, count) = current {
                for _ in 0..*count {
                    consume_one(entries, idx);
                }
            }
        }
        let mut idx = 0;
        while idx < entries.len() {
            consume_one(entries, &mut idx);
        }
        assert_eq!(idx, entries.len());
    }

    #[test]
    fn common_schema_events_handle_zero_empty_failing_debug_message_and_trace_id() {
        fn check<const BOOKMARK: bool>() {
            struct FailingDebug;
            impl core::fmt::Debug for FailingDebug {
                fn fmt(&self, _: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                    Err(core::fmt::Error)
                }
            }

            let empty_meta = tracing::callsite! {
                name: "ZeroFields",
                kind: tracing::metadata::Kind::EVENT,
                target: module_path!(),
                level: tracing::Level::INFO,
                fields:
            }
            .metadata();
            let empty_vs = empty_meta.fields().value_set(&[]);
            let empty_event = tracing::Event::new(empty_meta, &empty_vs);

            let local_strings = SpanStrings {
                trace_id: [0; 32],
                span_id: *b"0123456789abcdef",
                parent_span_id: None,
            };
            let mut out = RecordedCommonSchema::<BOOKMARK>::default();
            write_common_schema_record(
                &mut out,
                "2026-01-01T00:00:00Z",
                "ZeroFields",
                &empty_event,
                Some(local_strings),
            );
            assert_valid_struct_counts(&out.0);
            assert!(!out.0.iter().any(|e| matches!(e, Entry::Struct("PartC", _))));
            assert!(out.0.contains(&Entry::Struct("ext_dt", 1)));
            assert!(!out.0.iter().any(|e| matches!(e, Entry::Utf8("traceId", _))));

            let otel_strings = SpanStrings {
                trace_id: *b"00000000000000000000000000001234",
                span_id: *b"0000000000005678",
                parent_span_id: None,
            };
            let mixed_meta = tracing::callsite! {
                name: "MixedFields",
                kind: tracing::metadata::Kind::EVENT,
                target: module_path!(),
                level: tracing::Level::INFO,
                fields: skipped_empty, skipped_none, failing_dbg, message
            }
            .metadata();
            let none_opt: Option<u64> = None;
            let bad = FailingDebug;

            // String message -> Body, skipped Empty/None, and failing Debug still emits ""
            let mut out = RecordedCommonSchema::<BOOKMARK>::default();
            write_common_schema_record(
                &mut out,
                "2026-01-01T00:00:00Z",
                "MixedFields",
                &tracing::Event::new(
                    mixed_meta,
                    &tracing::valueset!(
                        mixed_meta.fields(),
                        skipped_empty = tracing::field::Empty,
                        skipped_none = none_opt,
                        failing_dbg = ?bad,
                        message = "hello"
                    ),
                ),
                Some(otel_strings),
            );
            assert_valid_struct_counts(&out.0);
            assert!(out.0.contains(&Entry::Struct("ext_dt", 2)));
            assert!(out.0.contains(&Entry::Utf8(
                "traceId",
                "00000000000000000000000000001234".to_string()
            )));
            assert!(out.0.contains(&Entry::Struct("PartC", 2)));
            assert!(out.0.contains(&Entry::Utf8("failing_dbg", String::new())));
            assert!(out.0.contains(&Entry::Utf8("Body", "hello".to_string())));

            // Scalar message -> does not panic and stays "message"
            let mut out = RecordedCommonSchema::<BOOKMARK>::default();
            write_common_schema_record(
                &mut out,
                "2026-01-01T00:00:00Z",
                "MixedFields",
                &tracing::Event::new(
                    mixed_meta,
                    &tracing::valueset!(mixed_meta.fields(), message = 42i64),
                ),
                None,
            );
            assert_valid_struct_counts(&out.0);
            assert!(out.0.contains(&Entry::Struct("PartC", 1)));
            assert!(out.0.contains(&Entry::Scalar("message", 42)));
        }

        check::<false>();
        check::<true>();
    }

    #[test]
    fn common_schema_spans_handle_zero_unrecorded_message_and_scalar_message() {
        use core::pin::Pin;
        use tracing_core::Subscriber;

        #[derive(Default)]
        struct SpanCapture(std::sync::Mutex<Vec<Vec<Entry>>>);

        impl EventWriter<CommonSchemaOutput> for SpanCapture {
            fn span_start(self: Pin<&Self>, _: SpanRef<'_>, _: u64, _: u32) {}

            fn span_stop(
                self: Pin<&Self>,
                times: (time::Timestamp, time::Timestamp),
                data: SpanRef<'_>,
                _: u64,
                _: u32,
            ) {
                let mut unbookmarked = RecordedCommonSchema::<false>::default();
                write_common_schema_span_stop(&mut unbookmarked, times, &data);
                assert_valid_struct_counts(&unbookmarked.0);

                let mut bookmarked = RecordedCommonSchema::<true>::default();
                write_common_schema_span_stop(&mut bookmarked, times, &data);
                assert_valid_struct_counts(&bookmarked.0);
                assert_eq!(unbookmarked.0, bookmarked.0);

                self.0.lock().unwrap().push(bookmarked.0);
            }

            fn write_record(
                self: Pin<&Self>,
                _: time::Timestamp,
                _: u64,
                _: u64,
                _: &str,
                _: &tracing_core::Level,
                _: u64,
                _: u32,
                _: &tracing::Event<'_>,
                _: Option<SpanStrings>,
            ) {
            }
        }

        let subscriber = crate::LayerBuilder::new_common_schema_events("CommonSchemaSpanCheck")
            .build_subscriber()
            .unwrap();
        let writer = SpanCapture::default();

        // 1. Zero-field span
        let empty_meta = tracing::callsite! {
            name: "EmptySpan",
            kind: tracing::metadata::Kind::SPAN,
            target: module_path!(),
            level: tracing::Level::INFO,
            fields:
        }
        .metadata();
        let empty_id = subscriber.new_span(&tracing::span::Attributes::new_root(
            empty_meta,
            &empty_meta.fields().value_set(&[]),
        ));

        // 2. Span with unrecorded `message = Empty` and one present field
        let msg_meta = tracing::callsite! {
            name: "MsgSpan",
            kind: tracing::metadata::Kind::SPAN,
            target: module_path!(),
            level: tracing::Level::INFO,
            fields: present, message
        }
        .metadata();
        let unrecorded_id = subscriber.new_span(&tracing::span::Attributes::new_root(
            msg_meta,
            &tracing::valueset!(
                msg_meta.fields(),
                present = 7i64,
                message = tracing::field::Empty
            ),
        ));

        // 3. Span with scalar `message = 99`
        let scalar_id = subscriber.new_span(&tracing::span::Attributes::new_root(
            msg_meta,
            &tracing::valueset!(msg_meta.fields(), message = 99i64),
        ));

        for id in [&empty_id, &unrecorded_id, &scalar_id] {
            let mut handle = None;
            crate::layer::common::enter_span_retained(
                subscriber.subscriber_id,
                id,
                Pin::new(&writer),
                1,
                0,
                None,
                |h| handle = Some(h),
            );
            let handle = handle.unwrap();
            crate::layer::common::exit_span_cached(&handle, Pin::new(&writer), 1, 0, None);
            drop(handle);
        }
        assert!(subscriber.try_close(empty_id));
        assert!(subscriber.try_close(unrecorded_id));
        assert!(subscriber.try_close(scalar_id));

        let captured = writer.0.lock().unwrap();
        assert_eq!(captured.len(), 3);
        // EmptySpan: no PartC, ext_dt has 1 field (spanId only, no NUL traceId)
        assert!(
            !captured[0]
                .iter()
                .any(|e| matches!(e, Entry::Struct("PartC", _)))
        );
        assert!(captured[0].contains(&Entry::Struct("ext_dt", 1)));
        // Unrecorded message: PartC has count 1 (present = 7)
        assert!(captured[1].contains(&Entry::Struct("PartC", 1)));
        assert!(captured[1].contains(&Entry::Scalar("present", 7)));
        // Scalar message: PartC has count 1 (message = 99)
        assert!(captured[2].contains(&Entry::Struct("PartC", 1)));
        assert!(captured[2].contains(&Entry::Scalar("message", 99)));
    }
}
