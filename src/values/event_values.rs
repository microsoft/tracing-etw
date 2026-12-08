use core::fmt::Write;

use tracing::field;

use crate::values::*;

// Both TraceLogging and EventHeader encode struct field counts in 7 bits (max 127).
#[allow(dead_code)]
pub(crate) const MAX_STRUCT_FIELDS: u8 = 127;

// Counts present fields in `event` without formatting Debug/Display payloads, capped at 127.
#[allow(dead_code)]
pub(crate) fn count_event_fields(event: &tracing::Event<'_>) -> u8 {
    if event.metadata().fields().is_empty() {
        return 0;
    }

    struct FieldCounter(u8);

    impl field::Visit for FieldCounter {
        fn record_debug(&mut self, _field: &field::Field, _value: &dyn core::fmt::Debug) {
            if self.0 < MAX_STRUCT_FIELDS {
                self.0 += 1;
            }
        }
    }

    let mut counter = FieldCounter(0);
    event.record(&mut counter);
    counter.0
}

// Implemented on the EventBuilder types
#[allow(dead_code)]
pub(crate) trait AddFieldAndValue {
    #[inline(always)]
    fn can_add_field(&self) -> bool {
        true
    }

    fn add_field_value(&mut self, fv: &crate::values::FieldAndValue);

    // Adds a borrowed string without first converting it to an owned value.
    fn add_str_value(&mut self, field_name: &'static str, value: &str);
}

#[allow(dead_code)]
pub(crate) struct CommonSchemaPartCBuilder<'a, T: AddFieldAndValue + ?Sized> {
    inner: &'a mut T,
    remaining: u8,
}

#[allow(dead_code)]
impl<'a, T: AddFieldAndValue + ?Sized> CommonSchemaPartCBuilder<'a, T> {
    pub(crate) fn new(inner: &'a mut T, remaining: u8) -> Self {
        Self { inner, remaining }
    }

    pub(crate) fn make_visitor(
        inner: &'a mut T,
        remaining: u8,
    ) -> EventBuilderVisitorWrapper<CommonSchemaPartCBuilder<'a, T>> {
        EventBuilderVisitorWrapper::from(Self::new(inner, remaining))
    }

    pub(crate) fn remaining(&self) -> u8 {
        self.remaining
    }
}

impl<T: AddFieldAndValue + ?Sized> AddFieldAndValue for CommonSchemaPartCBuilder<'_, T> {
    #[inline(always)]
    fn can_add_field(&self) -> bool {
        self.remaining > 0
    }

    fn add_field_value(&mut self, fv: &FieldAndValue) {
        if matches!(fv.value, ValueTypes::None) || self.remaining == 0 {
            return;
        }
        self.remaining -= 1;

        let field_name = if fv.field_name == "message" && matches!(fv.value, ValueTypes::v_str(_)) {
            "Body"
        } else {
            fv.field_name
        };

        self.inner.add_field_value(&FieldAndValue {
            field_name,
            value: fv.value,
        });
    }

    fn add_str_value(&mut self, field_name: &'static str, value: &str) {
        if self.remaining == 0 {
            return;
        }
        self.remaining -= 1;

        let field_name = if field_name == "message" {
            "Body"
        } else {
            field_name
        };
        self.inner.add_str_value(field_name, value);
    }
}

// We need a wrapper because we cannot implement an external trait (field::Visit) on an external type (EventBuilder)
#[allow(dead_code)]
pub(crate) struct EventBuilderVisitorWrapper<T: AddFieldAndValue> {
    pub(crate) wrapped: T,
}

// Construct a wrapper from the EventBuilder type
impl<T: AddFieldAndValue> From<T> for EventBuilderVisitorWrapper<T> {
    fn from(value: T) -> Self {
        EventBuilderVisitorWrapper { wrapped: value }
    }
}

impl<T: AddFieldAndValue> field::Visit for EventBuilderVisitorWrapper<T> {
    fn record_debug(&mut self, field: &field::Field, value: &dyn core::fmt::Debug) {
        if !self.wrapped.can_add_field() {
            return;
        }
        // Event fields are copied into the builder immediately, so format on
        // the stack instead of allocating an owned string.
        let mut string = FormatBuffer::<FORMAT_INLINE_CAPACITY>::new();
        let formatted = if write!(string, "{:?}", value).is_ok() {
            string.as_str()
        } else {
            ""
        };

        self.wrapped.add_str_value(field.name(), formatted)
    }

    fn record_f64(&mut self, field: &field::Field, value: f64) {
        self.wrapped.add_field_value(&FieldAndValue {
            field_name: field.name(),
            value: &ValueTypes::from(value),
        })
    }

    fn record_i64(&mut self, field: &field::Field, value: i64) {
        self.wrapped.add_field_value(&FieldAndValue {
            field_name: field.name(),
            value: &ValueTypes::from(value),
        })
    }

    fn record_u64(&mut self, field: &field::Field, value: u64) {
        self.wrapped.add_field_value(&FieldAndValue {
            field_name: field.name(),
            value: &ValueTypes::from(value),
        })
    }

    fn record_i128(&mut self, field: &field::Field, value: i128) {
        self.wrapped.add_field_value(&FieldAndValue {
            field_name: field.name(),
            value: &ValueTypes::from(value),
        })
    }

    fn record_u128(&mut self, field: &field::Field, value: u128) {
        self.wrapped.add_field_value(&FieldAndValue {
            field_name: field.name(),
            value: &ValueTypes::from(value),
        })
    }

    fn record_bool(&mut self, field: &field::Field, value: bool) {
        self.wrapped.add_field_value(&FieldAndValue {
            field_name: field.name(),
            value: &ValueTypes::from(value),
        })
    }

    fn record_str(&mut self, field: &field::Field, value: &str) {
        self.wrapped.add_str_value(field.name(), value)
    }

    // record_error uses tracing-core's Display-string default; see SpanValueVisitor.
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    use tracing::callsite::DefaultCallsite;

    #[derive(Default)]
    struct CountingSink(usize);

    impl AddFieldAndValue for CountingSink {
        fn add_field_value(&mut self, fv: &FieldAndValue) {
            if !matches!(fv.value, ValueTypes::None) {
                self.0 += 1;
            }
        }

        fn add_str_value(&mut self, _: &'static str, _: &str) {
            self.0 += 1;
        }
    }

    #[test]
    fn common_schema_partc_caps_fields_at_127() {
        static NAMES: [&str; 130] = ["field"; 130];
        static CALLSITE: DefaultCallsite = DefaultCallsite::new(&META);
        static META: tracing::Metadata<'static> = tracing::Metadata::new(
            "ManyFields",
            module_path!(),
            tracing::Level::INFO,
            Some(file!()),
            Some(line!()),
            Some(module_path!()),
            tracing::field::FieldSet::new(&NAMES, tracing_core::identify_callsite!(&CALLSITE)),
            tracing::metadata::Kind::EVENT,
        );

        let val: &dyn field::Value = &1u64;
        let fields: Vec<field::Field> = META.fields().iter().collect();
        let refs: [(&field::Field, Option<&(dyn field::Value + '_)>); 130] =
            core::array::from_fn(|i| (&fields[i], Some(val)));
        let vs = META.fields().value_set(&refs);
        let event = tracing::Event::new(&META, &vs);

        let count = count_event_fields(&event);
        assert_eq!(count, MAX_STRUCT_FIELDS);

        let mut sink = CountingSink::default();
        let mut visitor = CommonSchemaPartCBuilder::make_visitor(&mut sink, count);
        event.record(&mut visitor);
        assert_eq!(visitor.wrapped.remaining(), 0);
        assert_eq!(sink.0, MAX_STRUCT_FIELDS as usize);
    }
}
